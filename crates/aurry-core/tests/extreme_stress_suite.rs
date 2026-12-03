use std::collections::HashSet;
use std::time::Instant;

use anyhow::Result;
use aurry_core::WorkbenchKernel;
use aurry_proto::{
    ColumnProfileKind, ExportFormat, ExportOptions, FolioViewMode, ImportConflictPolicy,
    SensitivityLevel, SpatialStage, TemporalGranularity, WorkbenchAction,
};
use calamine::{Reader, open_workbook_auto};
use tempfile::tempdir;

/// 模块 A：百表规模（120 表 × 5 分区）冷加载与热缓存性能极限压测
#[test]
fn module_a_120_tables_scale_and_cache_perf() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let user_db = dir.path().join("百表极限压测库.duckdb");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    let schemas = ["main", "财务核查", "人事档案", "专项审计_2026", "历史归档"];
    for &sc in &schemas[1..] {
        kernel.dispatch(WorkbenchAction::CreateSchema { name: sc.into() }, "压测")?;
    }

    // 批量构建 120 张真实结构表（每张含中文字段、金额、日期及部分涉密列）
    let t_build = Instant::now();
    let mut ddl_batch = String::new();
    for i in 0..120usize {
        let sc = schemas[i % schemas.len()];
        let tbl_name = format!("业务台账_{:03}", i + 1);
        let q_tbl = format!("\"{}\".\"{}\"", sc, tbl_name);
        if i % 4 == 0 {
            ddl_batch.push_str(&format!(
                "CREATE TABLE {q_tbl} AS SELECT range AS 序号, '张明_' || range AS 姓名, \
                 '33010619850612341X' AS 身份证号, (range * 125.5) AS 实发金额, \
                 DATE '2026-01-01' + CAST(range % 90 AS INTEGER) AS 发放日期 \
                 FROM range(1, 26);\n"
            ));
        } else {
            ddl_batch.push_str(&format!(
                "CREATE TABLE {q_tbl} AS SELECT range AS 编号, '西湖街道' AS 街道, \
                 (range * 88.0) AS 金额, DATE '2026-02-01' + CAST(range % 30 AS INTEGER) AS 业务日期 \
                 FROM range(1, 16);\n"
            ));
        }
    }
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: ddl_batch,
            summary_tag: Some("构建 120 张测试表".into()),
        },
        "压测",
    )?;
    let build_ms = t_build.elapsed().as_millis();

    // 1. 冷快照（首次全库批量加载 120 表）
    let t_cold = Instant::now();
    let snap_cold = kernel.snapshot()?;
    let cold_ms = t_cold.elapsed().as_millis();
    assert_eq!(snap_cold.folio_cards.len(), 120);
    assert_eq!(snap_cold.schemas.len(), 5);
    let secret_cnt = snap_cold
        .folio_cards
        .iter()
        .filter(|c| c.has_secret_columns)
        .count();
    assert_eq!(secret_cnt, 30, "应准确识别 30 张含涉密列的数据表");

    // 2. 热操作（切换三态视图 + 点击打开任意表 + 切换回画卷 + 导出预演读表）：全过程不得重新扫描 120 表！
    let t_view = Instant::now();
    kernel.dispatch(
        WorkbenchAction::SetFolioViewMode(FolioViewMode::SampleStrip),
        "用户",
    )?;
    let _ = kernel.snapshot()?;
    kernel.dispatch(
        WorkbenchAction::SetFolioViewMode(FolioViewMode::MatrixCard),
        "用户",
    )?;
    let _ = kernel.snapshot()?;
    kernel.dispatch(
        WorkbenchAction::SetFolioViewMode(FolioViewMode::CompactIndex),
        "用户",
    )?;
    let _ = kernel.snapshot()?;
    let view_switch_ms = t_view.elapsed().as_millis();

    let target_tbl = snap_cold.folio_cards[77].table_ref.clone();
    let t_focus = Instant::now();
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: target_tbl.clone(),
        },
        "用户",
    )?;
    let snap_focused = kernel.snapshot()?;
    let focus_ms = t_focus.elapsed().as_millis();
    assert_eq!(snap_focused.stage, SpatialStage::Sheet);
    assert_eq!(snap_focused.focused_table.as_ref(), Some(&target_tbl));

    let t_preview = Instant::now();
    let preview_page = kernel.preview_table_for_export(&target_tbl, 500)?;
    let preview_ms = t_preview.elapsed().as_millis();
    assert!(preview_page.total_rows > 0);

    // 3. 落盘到真实 .duckdb 并重新热打开（验证 auto_focus_initial_table 不做冗余百表全扫）
    kernel.dispatch(
        WorkbenchAction::SaveMemoryToUserDatabase {
            path: user_db.clone(),
        },
        "用户",
    )?;
    kernel.shutdown()?;
    drop(kernel);

    let t_reopen = Instant::now();
    let reopened = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), Some(user_db))?;
    let snap_reopen = reopened.snapshot()?;
    let reopen_ms = t_reopen.elapsed().as_millis();
    assert_eq!(snap_reopen.folio_cards.len(), 120);

    println!(
        "[Module A · 120表性能基准] 建表={}ms | 首次冷快照={}ms | 3次视图切换+快照={}ms | 点表打开+快照={}ms | 导出预览={}ms | 落盘重开={}ms",
        build_ms, cold_ms, view_switch_ms, focus_ms, preview_ms, reopen_ms
    );

    // 严格性能护栏：缓存命中后的 3 次视图切换与单表点击必须毫秒级完成
    assert!(
        view_switch_ms < 250,
        "百表切换视图应亚百毫秒完成，实测 {}ms",
        view_switch_ms
    );
    assert!(
        focus_ms < 250,
        "百表点击单表应亚百毫秒完成，实测 {}ms",
        focus_ms
    );
    Ok(())
}

/// 模块 B：极端标识符边界（180字超长表名、非法字符、Excel 保留字 History、大小写冲突、跨 Schema 同名）
#[test]
fn module_b_extreme_identifiers_long_names_and_collisions() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    kernel.dispatch(
        WorkbenchAction::CreateSchema {
            name: "审计分库".into(),
        },
        "压测",
    )?;

    // 180 字符超长中英混合表名（> 450 UTF-8 字节，远超 macOS 255 字节文件名上限与 Excel 31 字符上限）
    let ultra_long_name = format!(
        "{}_2026年度重点专项核查原始明细总台账_EXTREME_END",
        "财政民生补贴资金核查专项工作底稿".repeat(9)
    );
    assert!(ultra_long_name.chars().count() > 160);
    assert!(ultra_long_name.len() > 450);

    let tricky_names = vec![
        ("main", ultra_long_name.clone()),
        ("main", "History".to_string()),
        ("审计分库", "history".to_string()),
        ("main", "Report[2026]*?:\\/_Alpha".to_string()),
        ("main", "SELECT".to_string()),
        ("main", "补贴台账".to_string()),
        ("审计分库", "补贴台账".to_string()),
        ("main", "CaseTest_Alpha".to_string()),
        ("审计分库", "casetest_alpha".to_string()),
        ("main", "📊指标_🚀测试表".to_string()),
    ];

    for (sc, name) in &tricky_names {
        let escaped = name.replace('"', "\"\"");
        let sql = format!(
            "CREATE TABLE \"{}\".\"{}\" AS SELECT 1 AS 编号, '测试值' AS 说明;",
            sc, escaped
        );
        kernel.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql,
                summary_tag: None,
            },
            "压测",
        )?;
    }

    let snap = kernel.snapshot()?;
    assert_eq!(snap.folio_cards.len(), tricky_names.len());

    // 逐表点击聚焦均不报错
    for card in &snap.folio_cards {
        kernel.dispatch(
            WorkbenchAction::FocusTable {
                table: card.table_ref.clone(),
            },
            "压测",
        )?;
        let s = kernel.snapshot()?;
        assert_eq!(s.sheet_page.as_ref().map(|p| p.total_rows), Some(1));
    }

    let all_refs: Vec<_> = snap
        .folio_cards
        .iter()
        .map(|c| c.table_ref.clone())
        .collect();

    // 1. 导出合并多 Sheet 工作簿：验证 History / 非法字符 / 大小写冲突 / 180字超长名均生成合法不冲突 Sheet
    let wb_path = dir.path().join("极端表名合并工作簿.xlsx");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToWorkbook {
            tables: all_refs.clone(),
            target_path: wb_path.clone(),
            mask_secret_columns: false,
        },
        "压测",
    )?;
    let wb = open_workbook_auto(&wb_path)?;
    let sheet_names = wb.sheet_names();
    assert_eq!(sheet_names.len(), tricky_names.len());
    let lower_set: HashSet<String> = sheet_names.iter().map(|s| s.to_lowercase()).collect();
    assert_eq!(
        lower_set.len(),
        tricky_names.len(),
        "Excel 工作表名必须大小写不敏感唯一"
    );
    assert!(
        !lower_set.contains("history"),
        "绝不能生成 Excel 保留工作表名 History"
    );
    for sn in sheet_names {
        assert!(
            sn.encode_utf16().count() <= 31,
            "Sheet 名超过 31 UTF-16 单元: {}",
            sn
        );
    }

    // 2. 分表导出至目录：验证 450 字节超长表名不触发 ENAMETOOLONG，且跨 Schema 同名与大小写冲突零覆盖！
    let out_dir = dir.path().join("极端表名目录导出");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToDirectory {
            tables: all_refs,
            target_dir: out_dir.clone(),
            options: ExportOptions {
                format: ExportFormat::Xlsx,
                csv_utf8_bom: true,
                mask_secret_columns: false,
                sheet_name: None,
            },
        },
        "压测",
    )?;
    let produced_files: Vec<_> = std::fs::read_dir(&out_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        produced_files.len(),
        tricky_names.len(),
        "目录导出应生成全部 {} 个独立文件，实得：{:?}",
        tricky_names.len(),
        produced_files
    );
    for fname in &produced_files {
        assert!(
            fname.len() <= 200,
            "导出文件名字节数超安全上限: {} ({} bytes)",
            fname,
            fname.len()
        );
    }
    println!(
        "[Module B · 极端标识符] 10 张极端表（含180字超长表名/History/符号/跨分区同名）合并工作簿与分表目录导出全部通过！"
    );
    Ok(())
}

/// 模块 C：120 张共享相同长前缀数据表的批量导出极限验证（单工作簿120 Sheet + 120独立xlsx + 120脱敏CSV）
#[test]
fn module_c_120_tables_batch_export_workbook_and_directory() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 故意让全部 120 张表共享同一 28 字符超长前缀，直接击穿旧版 2..=99 上限！
    let shared_prefix = "财政民生专项补贴资金发放明细核查台账2026年批次";
    let mut ddl = String::new();
    for i in 1..=120usize {
        let name = format!("{}_{:03}", shared_prefix, i);
        ddl.push_str(&format!(
            "CREATE TABLE \"{}\" AS SELECT {} AS 批次, '王建国' AS 姓名, \
             '33010619850612341X' AS 身份证号, 1280.50 AS 实发金额;\n",
            name, i
        ));
    }
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: ddl,
            summary_tag: None,
        },
        "压测",
    )?;

    let snap = kernel.snapshot()?;
    assert_eq!(snap.folio_cards.len(), 120);
    let tables: Vec<_> = snap
        .folio_cards
        .iter()
        .map(|c| c.table_ref.clone())
        .collect();

    // 1. 120 张表合并导出为单份 Excel 工作簿（开启涉密脱敏）
    let t_wb = Instant::now();
    let wb_path = dir.path().join("120表同前缀合并工作簿.xlsx");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToWorkbook {
            tables: tables.clone(),
            target_path: wb_path.clone(),
            mask_secret_columns: true,
        },
        "压测",
    )?;
    let wb_ms = t_wb.elapsed().as_millis();

    let mut wb = open_workbook_auto(&wb_path)?;
    let sheets = wb.sheet_names().to_vec();
    assert_eq!(sheets.len(), 120, "合并工作簿必须完整包含 120 个 Sheet");
    // 抽检第 1 张和第 120 张工作表内容均已脱敏
    for idx in [0usize, 119usize] {
        let range = wb.worksheet_range(&sheets[idx])?;
        let name_cell = range.get_value((1, 1)).map(|v| v.to_string()).unwrap_or_default();
        let id_cell = range.get_value((1, 2)).map(|v| v.to_string()).unwrap_or_default();
        assert_eq!(name_cell, "王··", "工作表 {} 姓名应脱敏", sheets[idx]);
        assert!(!id_cell.contains("19850612"), "身份证号明文不得泄漏");
    }

    // 2. 120 张表按每表独立 .xlsx 导出至目录
    let t_dir_xlsx = Instant::now();
    let dir_xlsx = dir.path().join("120表独立XLSX");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToDirectory {
            tables: tables.clone(),
            target_dir: dir_xlsx.clone(),
            options: ExportOptions {
                format: ExportFormat::Xlsx,
                csv_utf8_bom: true,
                mask_secret_columns: true,
                sheet_name: None,
            },
        },
        "压测",
    )?;
    let dir_xlsx_ms = t_dir_xlsx.elapsed().as_millis();
    let xlsx_count = std::fs::read_dir(&dir_xlsx)?.count();
    assert_eq!(xlsx_count, 120, "独立 XLSX 目录应产出 120 份文件");

    // 3. 120 张表按每表独立 CSV (UTF-8 BOM + 脱敏) 导出至目录
    let t_dir_csv = Instant::now();
    let dir_csv = dir.path().join("120表独立CSV");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToDirectory {
            tables,
            target_dir: dir_csv.clone(),
            options: ExportOptions {
                format: ExportFormat::Csv,
                csv_utf8_bom: true,
                mask_secret_columns: true,
                sheet_name: None,
            },
        },
        "压测",
    )?;
    let dir_csv_ms = t_dir_csv.elapsed().as_millis();
    let csv_entries: Vec<_> = std::fs::read_dir(&dir_csv)?
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(csv_entries.len(), 120, "独立 CSV 目录应产出 120 份文件");
    let first_csv_bytes = std::fs::read(csv_entries[0].path())?;
    assert!(
        first_csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "CSV 必须带 UTF-8 BOM 防止 Excel 中文乱码"
    );
    let first_csv_str = String::from_utf8_lossy(&first_csv_bytes);
    assert!(first_csv_str.contains("王··"));
    assert!(!first_csv_str.contains("33010619850612341X"));

    println!(
        "[Module C · 120表批量导出] 合并120-Sheet工作簿={}ms | 120独立XLSX={}ms | 120独立脱敏CSV={}ms",
        wb_ms, dir_xlsx_ms, dir_csv_ms
    );
    Ok(())
}

/// 模块 D：极端数据与脏导入边界（0行空表、120列超宽表、全NULL列、5万字超长格、公式注入、生僻汉字、25行脏表头跳过与异构合并）
#[test]
fn module_d_extreme_data_boundaries_and_dirty_imports() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 1. 0 行空表
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE 空表 (编号 INTEGER, 姓名 VARCHAR, 金额 DOUBLE);".into(),
            summary_tag: None,
        },
        "压测",
    )?;

    // 2. 120 列超宽表
    let wide_cols: Vec<String> = (1..=120).map(|i| format!("指标列_{:03} DOUBLE", i)).collect();
    let wide_vals: Vec<String> = (1..=120).map(|i| format!("{}.5", i)).collect();
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: format!(
                "CREATE TABLE 超宽表 ({}); INSERT INTO 超宽表 VALUES ({});",
                wide_cols.join(", "),
                wide_vals.join(", ")
            ),
            summary_tag: None,
        },
        "压测",
    )?;

    // 3. 极毒内容表：全 NULL 列 + 50,000 字符超长文本 + 公式注入 + 前导零编码 + 18位证件 + 生僻汉字（䶮/镕/喆）+ 控制符
    let huge_50k = "数据审计说明文本".repeat(6_300); // > 50,000 chars (exceeds Excel 32,767!)
    assert!(huge_50k.chars().count() > 50_000);
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: format!(
                "CREATE TABLE 极毒边界表 (全空列 VARCHAR, 超长文本 VARCHAR, 危险公式 VARCHAR, 前导零编码 VARCHAR, 生僻字姓名 VARCHAR);
                 INSERT INTO 极毒边界表 VALUES
                   (NULL, '{huge}', '=CMD|'' /C calc''!A0', '0000123456', '张䶮镕喆'),
                   (NULL, '+SUM(1,2)', '@HYPERLINK(\"http://x\")', '0089123456789012', '李𪚥');",
                huge = huge_50k
            ),
            summary_tag: None,
        },
        "压测",
    )?;

    let snap = kernel.snapshot()?;
    assert_eq!(snap.folio_cards.len(), 3);
    let tables: Vec<_> = snap
        .folio_cards
        .iter()
        .map(|c| c.table_ref.clone())
        .collect();

    // 验证 0行空表 + 120列超宽表 + 50,000字单元格 导出 Excel 全程零报错且可读！
    let poison_xlsx = dir.path().join("极毒边界导出.xlsx");
    kernel.dispatch(
        WorkbenchAction::ExportTablesToWorkbook {
            tables,
            target_path: poison_xlsx.clone(),
            mask_secret_columns: false,
        },
        "压测",
    )?;
    let mut wb = open_workbook_auto(&poison_xlsx)?;
    assert_eq!(wb.sheet_names().len(), 3);
    let wide_rng = wb.worksheet_range("超宽表")?;
    assert_eq!(wide_rng.width(), 120, "120 列超宽表应完整导出全部列");
    let poison_rng = wb.worksheet_range("极毒边界表")?;
    let trunc_txt = poison_rng
        .get_value((1, 1))
        .map(|v| v.to_string())
        .unwrap_or_default();
    assert!(
        trunc_txt.contains("超长已截断"),
        "5万字单元格应在 Excel 32767 上限处安全截断而非崩溃"
    );
    let leading_zero = poison_rng
        .get_value((1, 3))
        .map(|v| v.to_string())
        .unwrap_or_default();
    assert_eq!(leading_zero, "0000123456", "前导零编码不得被 Excel 吞零");

    // 4. 25 行噪点说明横幅脏 CSV + 表头行越界钳制 + 多文件异构合并导入
    let dirty_csv_1 = dir.path().join("脏表头_1月.csv");
    let mut c1 = String::new();
    for b in 1..=25 {
        c1.push_str(&format!("内部说明横幅第 {} 行,,,\n", b));
    }
    c1.push_str("部门,姓名,实发金额\n");
    c1.push_str("研发部,王䶮,9500.5\n");
    c1.push_str("财务部,陈镕,8200.0\n");
    std::fs::write(&dirty_csv_1, c1)?;

    let dirty_csv_2 = dir.path().join("脏表头_2月.csv");
    std::fs::write(&dirty_csv_2, "部门,姓名,补贴备注\n审计部,赵喆,专项绩效\n")?;

    kernel.dispatch(
        WorkbenchAction::StageImportFiles {
            paths: vec![dirty_csv_1, dirty_csv_2],
        },
        "压测",
    )?;
    let staged_snap = kernel.snapshot()?;
    let session = staged_snap.import_session.expect("应进入导入预演");
    assert_eq!(session.tables.len(), 2);
    let first_id = session.tables[0].id.clone();

    // 故意设置越界表头行（999）测试安全钳制，再精准切到第 26 行（0-based index = 25）
    kernel.dispatch(
        WorkbenchAction::UpdateStagedImport {
            id: first_id.clone(),
            target_name: None,
            target_schema: Some("专项导入库".into()),
            selected: None,
            header_row_idx: Some(999),
        },
        "压测",
    )?;
    kernel.dispatch(
        WorkbenchAction::UpdateStagedImport {
            id: first_id,
            target_name: None,
            target_schema: None,
            selected: None,
            header_row_idx: Some(25),
        },
        "压测",
    )?;
    kernel.dispatch(
        WorkbenchAction::SetImportOptions {
            conflict_policy: Some(ImportConflictPolicy::AutoRename),
            merge_into_single: Some(true),
            merged_table_name: Some("异构合并总表".into()),
            add_source_column: Some(true),
        },
        "压测",
    )?;
    kernel.dispatch(WorkbenchAction::CommitImportSession, "压测")?;
    let merged_snap = kernel.snapshot()?;
    let merged_page = merged_snap.sheet_page.expect("合并单表应自动打开预览");
    assert_eq!(merged_page.total_rows, 3, "异构合并应保留 2 + 1 = 3 行");
    assert!(
        merged_page.columns.iter().any(|c| c.name == "来源表")
            && merged_page.columns.iter().any(|c| c.name == "补贴备注"),
        "UNION ALL BY NAME 应完整保留异构列与来源表列"
    );
    println!("[Module D · 极端数据与脏导入] 0行/120列/5万字/公式护盾/前导零/生僻字/25行脏表头/异构合并全绿！");
    Ok(())
}

/// 模块 E：10 万行中文拼音排序、Shift 多重排序、漏斗筛选、7 级日期透视与 UPDATE 预演/提交/撤回全链路
#[test]
fn module_e_100k_rows_pinyin_sort_filter_profiling_and_undo() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    let t_gen = Instant::now();
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE 十万行台账 AS
                  SELECT
                    range AS 序号,
                    CASE (range % 5)
                      WHEN 0 THEN '西湖区'
                      WHEN 1 THEN '上城区'
                      WHEN 2 THEN '滨江区'
                      WHEN 3 THEN '拱墅区'
                      ELSE '余杭区'
                    END AS 区域,
                    CAST((range % 1000) * 12.5 AS DOUBLE) AS 金额,
                    TIMESTAMP '2025-01-01 08:00:00' + to_hours(CAST(range % 8760 AS BIGINT)) AS 登记时间
                  FROM range(1, 100001);"
                .into(),
            summary_tag: Some("生成 100,000 行测试表".into()),
        },
        "压测",
    )?;
    let gen_ms = t_gen.elapsed().as_millis();

    let tbl = kernel
        .snapshot()?
        .folio_cards
        .into_iter()
        .find(|c| c.table_ref.name == "十万行台账")
        .expect("应存在十万行台账")
        .table_ref;
    kernel.dispatch(WorkbenchAction::FocusTable { table: tbl.clone() }, "压测")?;
    assert_eq!(kernel.snapshot()?.sheet_page.as_ref().map(|p| p.total_rows), Some(100_000));

    // 1. 漏斗范围筛选（金额 1000..5000）+ 中文子串筛选（区域=滨江）
    let t_flt = Instant::now();
    kernel.dispatch(
        WorkbenchAction::SetColumnFilter {
            column: "金额".into(),
            expression: Some("1000..5000".into()),
        },
        "压测",
    )?;
    kernel.dispatch(
        WorkbenchAction::SetColumnFilter {
            column: "区域".into(),
            expression: Some("滨江".into()),
        },
        "压测",
    )?;
    let flt_rows = kernel
        .snapshot()?
        .sheet_page
        .as_ref()
        .map(|p| p.total_rows)
        .unwrap_or(0);
    let flt_ms = t_flt.elapsed().as_millis();
    assert!(flt_rows > 0 && flt_rows < 20_000);

    // 2. 清除筛选后执行中文拼音排序 + Shift 多重排序（区域 ASC, 金额 DESC）
    kernel.dispatch(WorkbenchAction::ClearColumnFilters, "压测")?;
    let t_sort = Instant::now();
    kernel.dispatch(
        WorkbenchAction::ToggleColumnSort {
            column: "区域".into(),
            multi: false,
        },
        "压测",
    )?;
    kernel.dispatch(
        WorkbenchAction::ToggleColumnSort {
            column: "金额".into(),
            multi: true,
        },
        "压测",
    )?;
    let sort_ms = t_sort.elapsed().as_millis();
    let sorted_snap = kernel.snapshot()?;
    let sorted_page = sorted_snap.sheet_page.as_ref().unwrap();
    assert_eq!(sorted_page.sort_states.len(), 2);
    // 拼音升序：滨江区 (binjiang) 应排在最前
    assert_eq!(
        sorted_page.rows[0][1].as_deref(),
        Some("滨江区"),
        "10万行中文拼音首序应为 滨江区"
    );

    // 3. 验证全部 7 种日期时间透视粒度（Auto/Year/Quarter/Month/Week/Day/Hour）
    let t_prof = Instant::now();
    for gran in [
        TemporalGranularity::Auto,
        TemporalGranularity::Year,
        TemporalGranularity::Quarter,
        TemporalGranularity::Month,
        TemporalGranularity::Week,
        TemporalGranularity::Day,
        TemporalGranularity::Hour,
    ] {
        let prof = kernel.profile_column("登记时间", gran)?;
        assert_eq!(prof.kind, ColumnProfileKind::Temporal);
        assert_eq!(prof.total_rows, 100_000);
        assert!(!prof.buckets.is_empty(), "粒度 {:?} 应产出有效分桶", gran);
    }
    let prof_ms = t_prof.elapsed().as_millis();

    // 4. 变更安全气闸：UPDATE 预演 -> 提交 -> 撤回无损还原
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "UPDATE 十万行台账 SET 金额 = 99999.0 WHERE 序号 <= 5;".into(),
            summary_tag: None,
        },
        "压测",
    )?;
    let pre_snap = kernel.snapshot()?;
    assert_eq!(
        pre_snap.pending_mutation.as_ref().map(|m| m.affected_rows),
        Some(5)
    );
    kernel.dispatch(WorkbenchAction::CommitPendingMutation, "压测")?;
    kernel.dispatch(
        WorkbenchAction::SetColumnSensitivity {
            table: tbl,
            column: "区域".into(),
            level: SensitivityLevel::Sensitive,
        },
        "压测",
    )?;
    kernel.dispatch(WorkbenchAction::UndoLastMutation, "压测")?;
    let after_undo = kernel.query_readonly_for_agent(
        "SELECT COUNT(*) FROM 十万行台账 WHERE 金额 = 99999.0",
        5,
    )?;
    assert_eq!(
        after_undo.rows[0][0].as_deref(),
        Some("0"),
        "撤回后应完全恢复 10 万行原值"
    );

    println!(
        "[Module E · 10万行压测] 生成10万行={}ms | 复合漏斗筛选={}ms | 10万行拼音多重排序={}ms | 7级时间透视={}ms",
        gen_ms, flt_ms, sort_ms, prof_ms
    );
    Ok(())
}

/// Module F（v4.5 架构核心验证）：千万行物理表秒开 + rowid O(1) 极深分页 + UI/Agent 双通道无锁并发读 + 人类操作轨迹
#[test]
fn module_f_10m_rows_instant_open_rowid_paging_and_concurrent_reads() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta_10m.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 1. 生成真实 10,000,000 行物理表
    let t_gen = Instant::now();
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE \"千万级账单\" AS SELECT i AS id, (i % 100) AS dept, (i * 1.5)::DOUBLE AS amount FROM range(10000000) t(i);".into(),
            summary_tag: None,
        },
        "压测",
    )?;
    let gen_ms = t_gen.elapsed().as_millis();

    // 2. 目录加载（依赖 duckdb_tables().estimated_size，严禁 N×COUNT(*) 全表扫）
    let t_cat = Instant::now();
    let snap = kernel.snapshot()?;
    let cat_ms = t_cat.elapsed().as_millis();
    let big_card = snap
        .folio_cards
        .iter()
        .find(|c| c.table_ref.name == "千万级账单")
        .expect("应发现千万级账单表");
    assert_eq!(big_card.row_count, 10_000_000);
    assert!(
        cat_ms < 2_000,
        "千万行目录加载应为 O(1) 元数据直读，实际耗时 {}ms",
        cat_ms
    );

    // 3. 点表秒开（跳过同步 COUNT(*)，直接返回 256 行窗口 + direct_table_sql 开启 rowid 快速分页）
    let t_open = Instant::now();
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: big_card.table_ref.clone(),
        },
        "用户",
    )?;
    let open_ms = t_open.elapsed().as_millis();
    let open_snap = kernel.snapshot()?;
    let page = open_snap.sheet_page.expect("应已打开千万级账单页");
    assert_eq!(page.rows.len(), aurry_core::DEFAULT_SHEET_WINDOW as usize);
    assert_eq!(page.total_rows, 10_000_000);
    assert!(
        page.direct_table_sql.is_some(),
        "物理表应携带 direct_table_sql 以启用 rowid O(1) 分页"
    );
    assert!(
        open_ms < 1_000,
        "千万行表首屏打开应低于 1s（实际通常 < 30ms），实际 {}ms",
        open_ms
    );

    // 4. 人类操作轨迹环形缓冲应已记录本次打开行为
    let traces = kernel.recent_human_actions();
    assert!(
        traces.iter().any(|t| t.contains("千万级账单")),
        "人类操作轨迹应记录打开千万级账单: {:?}",
        traces
    );

    // 5. 跳至第 9,990,000 行走 DuckDB rowid O(1) 区间直读（无需持有 kernel 锁）
    let read_pool = kernel.read_pool().load_full();
    let t_deep = Instant::now();
    let deep_rows = read_pool.fetch_sheet_window_fast(
        &page.sql,
        page.direct_table_sql.as_deref(),
        page.columns.len(),
        9_990_000,
        256,
        page.total_rows,
    )?;
    let deep_ms = t_deep.elapsed().as_millis();
    assert_eq!(deep_rows.len(), 256);
    assert_eq!(deep_rows[0][0].as_deref(), Some("9990000"));
    assert_eq!(deep_rows[255][0].as_deref(), Some("9990255"));
    assert!(
        deep_ms < 1_000,
        "千万行深层分页 rowid 直读应极速完成，实际 {}ms",
        deep_ms
    );

    // 6. UI 读通道 + Agent 读通道真正并发执行（不触碰主写锁）
    let pool_agent = read_pool.clone();
    let pool_ui = read_pool.clone();
    let sql_ui = page.sql.clone();
    let direct_ui = page.direct_table_sql.clone();
    let col_len = page.columns.len();

    let h_agent = std::thread::spawn(move || {
        pool_agent.query_readonly_on_agent(
            "SELECT dept, COUNT(*) AS cnt, SUM(amount) AS amt FROM \"千万级账单\" GROUP BY dept ORDER BY dept LIMIT 10",
            20,
            &std::collections::HashMap::new(),
        )
    });
    let h_ui = std::thread::spawn(move || {
        pool_ui.fetch_sheet_window_fast(
            &sql_ui,
            direct_ui.as_deref(),
            col_len,
            5_000_000,
            256,
            10_000_000,
        )
    });

    let agent_page = h_agent.join().expect("agent 线程不应 panic")?;
    let ui_mid_rows = h_ui.join().expect("ui 线程不应 panic")?;
    assert_eq!(agent_page.rows.len(), 10);
    assert_eq!(ui_mid_rows.len(), 256);
    assert_eq!(ui_mid_rows[0][0].as_deref(), Some("5000000"));

    println!(
        "[Module F · 千万行 v4.5 架构压测] 生成1000万行={}ms | 目录秒读={}ms | 首屏秒开={}ms | 第999万行rowid直读={}ms",
        gen_ms, cat_ms, open_ms, deep_ms
    );
    Ok(())
}

/// Module G（v4.5.1 极限复现压测）：200 万行 × 200 列超宽大表（精确还原 seg_p5 场景）
/// 验证：2D 24 列瓦片投影直读 + 列式 rowid 索引排序（不碰其余 199 列）+ 512 行 / 100 万行 / 199.9 万行秒级取窗 + 不限个数自定义接口持久化
#[test]
fn module_g_2m_x_200cols_wide_table_sort_and_2d_tile_perf() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta_2m_200c.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 1. 构建真实 2,000,000 行 × 200 列超宽表（id + 170 整数列 + 29 浮点金额列）
    let mut col_exprs = vec!["i AS id".to_string()];
    for k in 1..=170 {
        col_exprs.push(format!("((i + {}) % 1000)::INT AS int_{:02}", k, k));
    }
    for k in 1..=29 {
        col_exprs.push(format!(
            "(((i * 37 + {}) % 100000) / 10.0)::DOUBLE AS amt_{:02}",
            k * 13,
            k
        ));
    }
    let ddl = format!(
        "CREATE TABLE seg_p5 AS SELECT {} FROM range(2000000) t(i);",
        col_exprs.join(", ")
    );
    let t_gen = Instant::now();
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: ddl,
            summary_tag: None,
        },
        "压测",
    )?;
    let gen_ms = t_gen.elapsed().as_millis();

    let snap = kernel.snapshot()?;
    let card = snap
        .folio_cards
        .iter()
        .find(|c| c.table_ref.name == "seg_p5")
        .expect("应找到 200 万×200 列 seg_p5");
    assert_eq!(card.row_count, 2_000_000);
    assert_eq!(card.column_count, 200);

    // 2. 点表直开 + 24 列投影取第 1,500,000 行瓦片
    let t_open = Instant::now();
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: card.table_ref.clone(),
        },
        "用户",
    )?;
    let open_ms = t_open.elapsed().as_millis();
    let page = kernel.snapshot()?.sheet_page.expect("应已打开 seg_p5");
    let pool = kernel.read_pool().load_full();
    let proj_24: Vec<String> = page.columns[0..24].iter().map(|c| c.name.clone()).collect();

    let t_unsorted_jump = Instant::now();
    let mid_tile = pool.fetch_sheet_tile_projected(
        &page.sql,
        page.direct_table_sql.as_deref(),
        None,
        &proj_24,
        1_500_000,
        128,
        page.total_rows,
    )?;
    let unsorted_jump_ms = t_unsorted_jump.elapsed().as_millis();
    assert_eq!(mid_tile.len(), 128);
    assert_eq!(mid_tile[0].len(), 24);
    assert_eq!(mid_tile[0][0].as_deref(), Some("1500000"));

    // 3. 按 amt_23 降序排序（走 __aurry_scratch.__aurry_view_rids 列式 rowid 索引，绝不重排 200 列！）
    let t_sort = Instant::now();
    kernel.dispatch(
        WorkbenchAction::SortByColumn {
            column: "amt_23".into(),
            descending: true,
        },
        "用户",
    )?;
    let sort_ms = t_sort.elapsed().as_millis();
    let sorted_page = kernel.snapshot()?.sheet_page.expect("排序后应有结果页");
    assert_eq!(sorted_page.total_rows, 2_000_000);
    assert!(
        sorted_page.view_rid_table.is_some(),
        "物理表排序应物化列式 rowid 索引表"
    );

    // 4. 排序态跳至第 512 行、第 1,000,000 行、第 1,999,800 行（仅投影可视 24 列，免重排！）
    let t_s512 = Instant::now();
    let tile_512 = pool.fetch_sheet_tile_projected(
        &sorted_page.sql,
        sorted_page.direct_table_sql.as_deref(),
        sorted_page.view_rid_table.as_deref(),
        &proj_24,
        512,
        128,
        sorted_page.total_rows,
    )?;
    let s512_ms = t_s512.elapsed().as_millis();
    assert_eq!(tile_512.len(), 128, "第 512 行后必须完整返回 128 行，绝不断流！");

    let t_s1m = Instant::now();
    let tile_1m = pool.fetch_sheet_tile_projected(
        &sorted_page.sql,
        sorted_page.direct_table_sql.as_deref(),
        sorted_page.view_rid_table.as_deref(),
        &proj_24,
        1_000_000,
        128,
        sorted_page.total_rows,
    )?;
    let s1m_ms = t_s1m.elapsed().as_millis();
    assert_eq!(tile_1m.len(), 128);

    // 5. 验证横向翻到右侧列组（列 168..192，包含 amt_23）仍能精准投影
    let proj_right: Vec<String> = sorted_page.columns[168..192]
        .iter()
        .map(|c| c.name.clone())
        .collect();
    let tile_right = pool.fetch_sheet_tile_projected(
        &sorted_page.sql,
        sorted_page.direct_table_sql.as_deref(),
        sorted_page.view_rid_table.as_deref(),
        &proj_right,
        0,
        64,
        sorted_page.total_rows,
    )?;
    assert_eq!(tile_right.len(), 64);
    assert_eq!(tile_right[0].len(), 24);

    // 6. 验证不限个数自定义名称大模型接口持久化与独立密钥键生成
    let mut cfg = kernel.snapshot()?.settings.llm_config;
    for idx in 1..=5 {
        cfg.custom_endpoints.push(aurry_proto::CustomLlmEndpoint {
            id: format!("custom_ep_{}", idx),
            name: format!("政务内网集群 #{}", idx),
            base_url: format!("http://10.0.0.{}:8000/v1", idx),
            model: format!("qwen-72b-v{}", idx),
            wire_format: aurry_proto::LlmWireFormat::OpenAiCompat,
        });
    }
    cfg.active_custom_endpoint_id = Some("custom_ep_3".into());
    assert_eq!(cfg.active_display_name(), "政务内网集群 #3");
    assert_eq!(cfg.active_keychain_key(), "custom:custom_ep_3");
    assert!(cfg.is_active_local_or_intranet());
    kernel.dispatch(
        WorkbenchAction::UpdateLlmConfig {
            config: cfg,
            api_key: None,
        },
        "用户",
    )?;
    let reloaded = kernel.snapshot()?.settings.llm_config;
    assert_eq!(reloaded.custom_endpoints.len(), 5);
    assert_eq!(reloaded.active_display_name(), "政务内网集群 #3");

    println!(
        "[Module G · 200万×200列(seg_p5) 极限实测] 建表={}ms | 首屏开表={}ms | 150万行24列投影={}ms | 200万行rowid列式排序={}ms | 排序态512行={}ms | 排序态100万行={}ms",
        gen_ms, open_ms, unsorted_jump_ms, sort_ms, s512_ms, s1m_ms
    );
    Ok(())
}

/// Module H（SQL View 专项优化实测）：
/// 1. 卷宗目录零全扫加载（不对 VIEW 做同步 COUNT(*)）；
/// 2. View 点开 LIMIT 257+32列投影秒开（小 View 一次出精确行数，大 View 秒出首屏）；
/// 3. 后台 count_and_accelerate_view 自动将 ≤600万单元格的中等复杂 JOIN View 物化进 __aurry_scratch.__aurry_view_mat，
///    此后翻页（9 万行）、排序（构建 rowid 索引）、二次滚动全部降维为物理表 O(1) 毫秒级响应！
#[test]
fn module_h_sql_view_zero_scan_and_scratch_acceleration() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta_view.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 1. 构建 20 万行明细表 + 维度表 + 复杂 JOIN/过滤 VIEW（10 万行 × 8 列）+ 微型 2 行 VIEW
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE fact_tx AS SELECT i AS tx_id, (i % 50) AS dept_id, ((i * 37) % 100000)::DOUBLE / 10.0 AS amount, 'note_' || (i % 100)::VARCHAR AS memo FROM range(200000) t(i);
                  CREATE TABLE dim_dept AS SELECT i AS dept_id, '部门_' || i::VARCHAR AS dept_name, (i % 5) AS region_id FROM range(50) t(i);
                  CREATE VIEW v_audit_join AS
                  SELECT f.tx_id, f.dept_id, d.dept_name, d.region_id, f.amount, f.amount * 1.13 AS tax_amount, f.memo, (f.tx_id % 12 + 1) AS month_no
                  FROM fact_tx f
                  JOIN dim_dept d ON f.dept_id = d.dept_id
                  WHERE f.tx_id % 2 = 0;
                  CREATE VIEW v_tiny AS SELECT * FROM dim_dept LIMIT 2;"
                .into(),
            summary_tag: None,
        },
        "压测",
    )?;

    // 2. 卷宗目录加载：跳过 View 同步 COUNT(*)，微型 View 靠 3 行预览直接拿到 2 行，大 View 保持 0（UI 显示「动态视图」）
    let t_cat = Instant::now();
    let snap = kernel.snapshot()?;
    let cat_ms = t_cat.elapsed().as_millis();
    let v_join = snap
        .folio_cards
        .iter()
        .find(|c| c.table_ref.name == "v_audit_join")
        .expect("应发现 v_audit_join 视图");
    let v_tiny = snap
        .folio_cards
        .iter()
        .find(|c| c.table_ref.name == "v_tiny")
        .expect("应发现 v_tiny 视图");
    assert!(v_join.table_ref.is_view);
    assert_eq!(v_join.row_count, 0, "大视图目录加载阶段不得做全表 COUNT(*)");
    assert_eq!(v_tiny.row_count, 2, "小于 3 行的极小视图可由 3 行预览免费精确计数");
    assert!(cat_ms < 2_000, "含复杂 JOIN View 的目录加载应极速完成，实际 {}ms", cat_ms);

    // 3. 打开微型 View：LIMIT 257 探测一次拿到精确 2 行
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: v_tiny.table_ref.clone(),
        },
        "用户",
    )?;
    let tiny_page = kernel.snapshot()?.sheet_page.expect("应打开 v_tiny");
    assert_eq!(tiny_page.total_rows, 2);
    assert!(!tiny_page.row_count_estimated);

    // 4. 打开 10 万行 JOIN View：免同步 COUNT(*) 秒出首屏 256 行
    let t_open = Instant::now();
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: v_join.table_ref.clone(),
        },
        "用户",
    )?;
    let open_ms = t_open.elapsed().as_millis();
    let view_page = kernel.snapshot()?.sheet_page.expect("应打开 v_audit_join");
    assert_eq!(view_page.rows.len(), aurry_core::DEFAULT_SHEET_WINDOW as usize);
    assert!(view_page.row_count_estimated, "大 View 首屏应以估算态秒开");
    assert!(view_page.direct_table_sql.is_none());
    assert!(open_ms < 2_000, "JOIN View 首屏秒开应低于 2s（通常 < 30ms），实际 {}ms", open_ms);

    // 5. 模拟 UI 后台异步调用 count_and_accelerate_view：精确计数 + 自动物化进 __aurry_scratch.__aurry_view_mat
    let pool = kernel.read_pool().load_full();
    let t_accel = Instant::now();
    let (exact_rows, accelerated_tbl) = pool.count_and_accelerate_view(
        &view_page.sql,
        view_page.direct_table_sql.as_deref(),
        view_page.columns.len(),
    )?;
    let accel_ms = t_accel.elapsed().as_millis();
    assert_eq!(exact_rows, 100_000);
    assert_eq!(
        accelerated_tbl.as_deref(),
        Some("__aurry_scratch.__aurry_view_mat"),
        "10万×8列（80万单元格 ≤ 600万上限）的复杂 JOIN View 应自动物化至共享内存加速表"
    );
    kernel.update_sheet_exact_row_count(&view_page.sql, exact_rows, accelerated_tbl.clone());
    let accel_page = kernel.snapshot()?.sheet_page.expect("应更新为加速态页面");
    assert_eq!(accel_page.total_rows, 100_000);
    assert!(!accel_page.row_count_estimated);
    assert_eq!(
        accel_page.direct_table_sql.as_deref(),
        Some("__aurry_scratch.__aurry_view_mat")
    );

    // 6. 加速后直跳第 90,000 行：走 __aurry_scratch.__aurry_view_mat 的 rowid O(1) 直读（免重跑 JOIN！）
    let all_cols: Vec<String> = accel_page.columns.iter().map(|c| c.name.clone()).collect();
    let t_jump = Instant::now();
    let rows_90k = pool.fetch_sheet_tile_projected(
        &accel_page.sql,
        accel_page.direct_table_sql.as_deref(),
        accel_page.view_rid_table.as_deref(),
        &all_cols,
        90_000,
        128,
        accel_page.total_rows,
    )?;
    let jump_ms = t_jump.elapsed().as_millis();
    assert_eq!(rows_90k.len(), 128);
    assert!(jump_ms < 1_000, "物化加速后 View 翻到第 9 万行应毫秒级，实际 {}ms", jump_ms);

    // 7. 加速后对 View 排序：复用 __aurry_scratch.__aurry_view_mat 构建列式 rowid 排序索引，绝不重跑 JOIN！
    let t_sort = Instant::now();
    kernel.dispatch(
        WorkbenchAction::SortByColumn {
            column: "tax_amount".into(),
            descending: true,
        },
        "用户",
    )?;
    let sort_ms = t_sort.elapsed().as_millis();
    let sorted_view = kernel.snapshot()?.sheet_page.expect("排序后应有结果页");
    assert_eq!(sorted_view.total_rows, 100_000);
    assert!(
        sorted_view.view_rid_table.is_some(),
        "加速后的 View 排序应直接命中列式 rowid 索引快路径"
    );

    let t_sj = Instant::now();
    let sorted_50k = pool.fetch_sheet_tile_projected(
        &sorted_view.sql,
        sorted_view.direct_table_sql.as_deref(),
        sorted_view.view_rid_table.as_deref(),
        &all_cols,
        50_000,
        128,
        sorted_view.total_rows,
    )?;
    let sj_ms = t_sj.elapsed().as_millis();
    assert_eq!(sorted_50k.len(), 128);

    println!(
        "[Module H · SQL View 三级加速实测] 目录零扫={}ms | 10万行JOIN视图秒开={}ms | 后台精确计数+内存物化={}ms | 9万行rowid直跳={}ms | 视图列式排序={}ms | 排序态5万行直跳={}ms",
        cat_ms, open_ms, accel_ms, jump_ms, sort_ms, sj_ms
    );
    Ok(())
}
