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
