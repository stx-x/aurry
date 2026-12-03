//! 性能门禁（Perf Gate）：把北极星指标写成可失败的测试。
//!
//! 每项指标都有预算上限，超出即测试失败、CI 变红。预算按 CI 云主机（调试构建）留足余量，
//! 目标是拦住数量级的退化（例如深度滚动从走索引退化为重扫），而不是追求微秒级精确。
//!
//! 运行：`cargo test -p aurry-core --test perf_gate -- --ignored --nocapture --test-threads=1`
//! 输出中以 `PERF|` 开头的行可直接汇总成报表。

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::Result;
use aurry_core::WorkbenchKernel;
use aurry_proto::WorkbenchAction;
use aurry_storage::LiveGlobalFilterEvent;
use tempfile::tempdir;

const ROWS: u64 = 3_000_000;

struct Budget {
    name: &'static str,
    actual_ms: u128,
    budget_ms: u128,
}

impl Budget {
    fn check(name: &'static str, actual_ms: u128, budget_ms: u128) -> Self {
        println!("PERF| {:<44} | {:>7} ms | 预算 {:>7} ms", name, actual_ms, budget_ms);
        Self {
            name,
            actual_ms,
            budget_ms,
        }
    }
}

#[test]
#[ignore = "性能门禁需独占运行，由 CI 专用步骤以 --ignored 串行执行"]
fn perf_gate_3m_rows_open_filter_scroll_sort() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("perf_gate_meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: format!(
                "CREATE TABLE \"性能门禁台账\" AS
                 SELECT i AS 序号,
                        (CASE i % 3 WHEN 0 THEN '张' WHEN 1 THEN '李' ELSE '王' END)
                            || '_' || CAST(i % 5000 AS VARCHAR) AS 姓名,
                        CASE WHEN i % 10 = 0 THEN '西湖街道' ELSE '拱墅街道' END AS 街道,
                        (i % 97) * 12.5 AS 金额,
                        DATE '2026-01-01' + CAST(i % 365 AS INTEGER) AS 发放日期,
                        '备注_' || CAST(i AS VARCHAR) AS 备注
                 FROM range({ROWS}) t(i);"
            ),
            summary_tag: None,
        },
        "门禁",
    )?;
    let snap = kernel.snapshot()?;
    let table = snap
        .folio_cards
        .iter()
        .find(|c| c.table_ref.name == "性能门禁台账")
        .expect("门禁表应存在")
        .table_ref
        .clone();

    let mut results = Vec::new();

    // 1. 300 万行打开首屏
    let t = Instant::now();
    kernel.dispatch(WorkbenchAction::FocusTable { table }, "用户")?;
    results.push(Budget::check("打开 300 万行表首屏", t.elapsed().as_millis(), 300));

    let snap = kernel.snapshot()?;
    let base_sql = snap.active_base_sql.clone().expect("应有基表 SQL");
    let physical = snap
        .active_physical_table_sql
        .clone()
        .expect("物理表应走 rowid 索引通道");
    let pool = kernel.read_pool().load_full();

    // 2. 流式全表筛选：首行延迟 + 完成（含补建 rowid 索引）
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    let mut first_row_ms = None;
    let mut done = None;
    pool.stream_global_filter_on_pool(
        &base_sql,
        Some(&physical),
        &[],
        &[],
        "西湖",
        512,
        &cancel,
        |ev| match ev {
            LiveGlobalFilterEvent::Batch { .. } => {
                first_row_ms.get_or_insert(t.elapsed().as_millis());
            }
            d @ LiveGlobalFilterEvent::Done { .. } => done = Some(d),
            _ => {}
        },
    )?;
    let stream_done_ms = t.elapsed().as_millis();
    results.push(Budget::check(
        "流式筛选首行出现",
        first_row_ms.expect("应有命中行"),
        300,
    ));
    results.push(Budget::check("流式筛选完成（含 rowid 索引）", stream_done_ms, 3_000));

    let Some(LiveGlobalFilterEvent::Done {
        final_sql,
        view_rid_table,
        total_matched,
        ..
    }) = done
    else {
        panic!("流式筛选应正常结束");
    };
    assert_eq!(total_matched, ROWS / 10);
    let rid_tbl = view_rid_table.expect("物理表流式筛选必须留下 rowid 索引");

    // 3. 流式筛选后深度滚动：按索引回表取块（回归点：不得退化为重扫）
    let cols: Vec<String> = ["序号", "姓名", "街道", "金额", "发放日期", "备注"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let t = Instant::now();
    let deep = pool.fetch_sheet_tile_projected(
        &final_sql,
        Some(&physical),
        Some(&rid_tbl),
        &cols,
        total_matched - 256,
        128,
        total_matched,
    )?;
    results.push(Budget::check("筛选后深滚取块（末尾 128 行）", t.elapsed().as_millis(), 150));
    assert_eq!(deep.len(), 128);
    assert!(deep.iter().all(|r| r[2].as_deref() == Some("西湖街道")));

    // 4. 内核中文拼音排序（叠加全表筛选）
    kernel.dispatch(
        WorkbenchAction::SetGlobalTableFilter {
            query: Some("西湖".into()),
        },
        "用户",
    )?;
    let t = Instant::now();
    kernel.dispatch(
        WorkbenchAction::ToggleColumnSort {
            column: "姓名".into(),
            multi: false,
        },
        "用户",
    )?;
    results.push(Budget::check("筛选结果中文拼音排序", t.elapsed().as_millis(), 5_000));
    let sorted = kernel.snapshot()?.sheet_page.expect("应有排序页");
    assert!(sorted.sort_states[0].pinyin_collation);
    assert_eq!(sorted.total_rows, ROWS / 10);

    // 5. 单次动作后的全量快照开销（目录缓存命中时应为毫秒级）
    let t = Instant::now();
    let _ = kernel.snapshot()?;
    results.push(Budget::check("全量快照重建", t.elapsed().as_millis(), 300));

    let over: Vec<String> = results
        .iter()
        .filter(|b| b.actual_ms > b.budget_ms)
        .map(|b| format!("{}：{}ms > 预算 {}ms", b.name, b.actual_ms, b.budget_ms))
        .collect();
    assert!(over.is_empty(), "性能门禁未通过：\n{}", over.join("\n"));
    Ok(())
}
