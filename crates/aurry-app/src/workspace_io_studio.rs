//! 导入与导出工作台（Import Studio / Export Studio）状态初始化、多口令解析与全选项流式导出引擎

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aurry_proto::{
    ExportColumnMaskMode, ExportColumnPlan, ExportCsvDelimiter, ExportCsvEncoding, ExportFormat,
    ExportJsonStyle, ExportOptions, ExportParquetCompression, SheetColumn, SplitExportMode,
    TableRef, WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::*;

use crate::workspace::{AurryWorkspace, HeavyOpKind};
use crate::workspace_state::IoTransferState;

/// 导入工作台中栏交互画布页签
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ImportCenterTab {
    #[default]
    Preview,
    Columns,
    MergeMatrix,
    UnlockStudio,
}

/// 导入左栏待导队列过滤条件
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ImportQueueFilter {
    #[default]
    All,
    Selected,
    Locked,
}

/// 导出工作台中栏交互画布页签
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ExportCenterTab {
    #[default]
    Preview,
    Columns,
    DeliveryPlan,
}

/// 导出工作台一键场景预设
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportStudioPreset {
    /// 政企脱敏交付（XLSX 多 Sheet + 涉密列自动柔化）
    GovMaskedXlsx,
    /// 数据科学/湖仓归档（Parquet ZSTD 高压）
    AnalyticsParquet,
    /// 传统财务/网银系统兼容（CSV GB18030）
    LegacyGb18030Csv,
    /// 流式工程与 AI 消费（JSONL 逐行 + 剔除涉密列）
    StreamingJsonlSafe,
}

/// 解析多口令池输入（与内核 `UnlockAllLockedImportFiles` 完全一致：兼容换行/逗号/分号/Tab/空格）
pub(crate) fn parse_password_pool_candidates(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed
            .split([',', '，', ';', '；', '\t', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        for tok in &tokens {
            let s = (*tok).to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
        if tokens.len() > 1
            && !trimmed.contains([',', '，', ';', '；', '\t'])
            && !out.iter().any(|p| p == trimmed)
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

impl IoTransferState {
    /// 构建并绑定全部导入/导出工作台输入状态与事件订阅
    pub(crate) fn init_for_workspace(
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        let import_table_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入入库表名")
        });
        let import_header_row_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("1");
            st.set_value("1", window, cx);
            st
        });
        let import_merged_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入合并后的总表名")
        });
        let import_new_schema_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入新分区名（如：2026审计）")
        });
        let import_password_pool_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 7)
                .placeholder("粘贴或键入任意多组候选密码（每行一个，或用逗号/分号/空格分隔），一次向全部加密文件及嵌套压缩包发起矩阵试探…")
        });
        let import_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜表名、文件名或拼音…")
        });
        let import_col_rename_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入新列名（回车确认）")
        });
        let folio_export_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜表名或拼音首字母…")
        });
        let export_split_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("筛选拆分维度列…")
        });
        let export_col_alias_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入导出列别名（回车确认）")
        });

        // 实时搜索框变更刷新
        for search_ent in [
            &import_search_input,
            &folio_export_search_input,
            &export_split_search_input,
        ] {
            cx.subscribe_in(
                search_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            )
            .detach();
        }

        // 多行口令池变更时实时更新候选口令计数徽标
        cx.subscribe_in(
            &import_password_pool_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        // 目标表名提交
        cx.subscribe_in(
            &import_table_name_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = state.read(cx).value().trim().to_string();
                    if let Some(staged) = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .and_then(|s| {
                            s.inspected_table_id
                                .as_deref()
                                .and_then(|id| s.tables.iter().find(|t| t.id == id))
                                .or_else(|| s.tables.first())
                        })
                    {
                        if !val.is_empty() && val != staged.target_table_name {
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImport {
                                    id: staged.id.clone(),
                                    target_name: Some(val),
                                    target_schema: None,
                                    selected: None,
                                    header_row_idx: None,
                                },
                                "用户",
                                window,
                                cx,
                            );
                        } else if val.is_empty() {
                            let restore = staged.target_table_name.clone();
                            state.update(cx, |s, cx| s.set_value(restore, window, cx));
                        }
                    }
                }
            },
        )
        .detach();

        // 表头行号提交
        cx.subscribe_in(
            &import_header_row_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let raw = state.read(cx).value().trim().to_string();
                    let Some(staged) = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .and_then(|s| {
                            s.inspected_table_id
                                .as_deref()
                                .and_then(|id| s.tables.iter().find(|t| t.id == id))
                                .or_else(|| s.tables.first())
                        })
                        .cloned()
                    else {
                        return;
                    };
                    if let Ok(one_based) = raw.parse::<usize>()
                        && one_based >= 1
                    {
                        let target_idx = one_based - 1;
                        if target_idx != staged.header_row_idx {
                            this.commit_active_import_name_edit(window, cx);
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImport {
                                    id: staged.id,
                                    target_name: None,
                                    target_schema: None,
                                    selected: None,
                                    header_row_idx: Some(target_idx),
                                },
                                "用户",
                                window,
                                cx,
                            );
                            return;
                        }
                    }
                    let canonical = format!("{}", staged.header_row_idx + 1);
                    if raw != canonical {
                        state.update(cx, |s, cx| s.set_value(canonical, window, cx));
                    }
                }
            },
        )
        .detach();

        // 合并总表名提交
        cx.subscribe_in(
            &import_merged_name_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = state.read(cx).value().to_string();
                    this.apply_action(
                        WorkbenchAction::SetImportOptions {
                            conflict_policy: None,
                            merge_into_single: None,
                            merged_table_name: Some(val),
                            add_source_column: None,
                        },
                        "用户",
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();

        // 新建分区名回车提交
        cx.subscribe_in(
            &import_new_schema_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = state.read(cx).value().trim().to_string();
                    if !raw.is_empty() {
                        let apply_all = this
                            .snapshot
                            .import_session
                            .as_ref()
                            .is_some_and(|s| s.merge_into_single);
                        this.apply_import_target_schema(raw, apply_all, window, cx);
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        )
        .detach();

        // 导入列名原地编辑提交
        cx.subscribe_in(
            &import_col_rename_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_import_col_rename(window, cx);
                }
            },
        )
        .detach();

        // 导出列别名原地编辑提交
        cx.subscribe_in(
            &export_col_alias_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_export_col_alias(cx);
                }
            },
        )
        .detach();

        Self {
            import_table_name_input,
            import_header_row_input,
            import_merged_name_input,
            import_new_schema_input,
            import_schema_popover_open: false,
            import_password_pool_input,
            import_remember_password: true,
            import_search_input,
            import_queue_filter: ImportQueueFilter::All,
            import_center_tab: ImportCenterTab::Preview,
            import_queue_scroll_handle: UniformListScrollHandle::new(),
            import_inspect_scroll_handle: UniformListScrollHandle::new(),
            import_inspect_h_scroll_handle: ScrollHandle::new(),
            import_editing_col_source: None,
            import_col_rename_input,
            export_popover_open: false,
            export_mask_secret: false,
            sheet_export_full_table: false,
            folio_export_popover_open: false,
            folio_export_selected: HashSet::new(),
            folio_export_format: ExportFormat::Xlsx,
            folio_export_excel_per_file: false,
            folio_export_list_scroll_handle: UniformListScrollHandle::new(),
            folio_export_search_input,
            export_inspected_table: None,
            export_inspect_page: None,
            export_inspect_scroll_handle: UniformListScrollHandle::new(),
            export_inspect_h_scroll_handle: ScrollHandle::new(),
            export_schema_filter: None,
            export_split_column: None,
            export_split_per_file: false,
            export_split_search_input,
            export_center_tab: ExportCenterTab::Preview,
            export_options: ExportOptions::default(),
            export_table_column_plans: HashMap::new(),
            export_hide_excluded_in_preview: false,
            export_editing_col_source: None,
            export_col_alias_input,
        }
    }
}

impl AurryWorkspace {
    /// 跨平台直接用系统默认应用打开刚导出的文件或目录
    pub(crate) fn open_exported_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !path.exists() {
            self.show_error_toast("目标文件或目录已移动或不存在", cx);
            return;
        }
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg(path).spawn();
        #[cfg(target_os = "windows")]
        let res = std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.display().to_string()])
            .spawn();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let res = std::process::Command::new("xdg-open").arg(path).spawn();
        if let Err(e) = res {
            self.show_error_toast(format!("无法直接打开文件：{}", e), cx);
        }
    }

    /// 提交当前正在原地编辑的导入列目标名称
    pub(crate) fn commit_import_col_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source_name) = self.io.import_editing_col_source.take() else {
            return;
        };
        let new_name = self
            .io
            .import_col_rename_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let Some(table_id) = self.snapshot.import_session.as_ref().and_then(|s| {
            s.inspected_table_id
                .clone()
                .or_else(|| s.tables.first().map(|t| t.id.clone()))
        }) else {
            cx.notify();
            return;
        };
        if !new_name.is_empty() {
            self.apply_action(
                WorkbenchAction::UpdateStagedImportColumn {
                    table_id,
                    source_name,
                    include: None,
                    target_name: Some(new_name),
                    type_override: None,
                    sensitivity_override: None,
                },
                "用户",
                window,
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// 提交当前正在原地编辑的导出列别名
    pub(crate) fn commit_export_col_alias(&mut self, cx: &mut Context<Self>) {
        let Some(source_name) = self.io.export_editing_col_source.take() else {
            return;
        };
        let alias = self
            .io
            .export_col_alias_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if let Some(tbl) = self.io.export_inspected_table.clone()
            && let Some(cols) = self
                .io
                .export_inspect_page
                .as_ref()
                .map(|p| p.columns.clone())
        {
            let plans = self.ensure_export_column_plans(&tbl, &cols);
            if let Some(p) = plans.iter_mut().find(|p| p.source_name == source_name) {
                p.alias = if alias.is_empty() {
                    p.source_name.clone()
                } else {
                    alias
                };
            }
        }
        cx.notify();
    }

    /// 获取或初始化指定表的导出列级裁剪/别名/逐列脱敏计划
    pub(crate) fn ensure_export_column_plans(
        &mut self,
        table: &TableRef,
        cols: &[SheetColumn],
    ) -> &mut Vec<ExportColumnPlan> {
        let entry = self
            .io
            .export_table_column_plans
            .entry(table.clone())
            .or_default();
        if entry.is_empty() {
            *entry = cols
                .iter()
                .map(|c| ExportColumnPlan {
                    source_name: c.name.clone(),
                    alias: c.name.clone(),
                    include: true,
                    mask_mode: ExportColumnMaskMode::InheritGlobal,
                })
                .collect();
        }
        entry
    }

    /// 组装当前导出工作台的完整 `ExportOptions`（融合格式、编码、分隔符、压缩、JSONL、排除涉密列、行数上限与单表列计划）
    pub(crate) fn build_effective_export_options(
        &self,
        table: Option<&TableRef>,
    ) -> ExportOptions {
        let mut opts = self.io.export_options.clone();
        opts.format = self.io.folio_export_format;
        opts.mask_secret_columns = self.io.export_mask_secret;
        opts.csv_utf8_bom = opts.csv_encoding == ExportCsvEncoding::Utf8Bom;
        if let Some(t) = table {
            opts.sheet_name = Some(t.name.clone());
            if let Some(plans) = self.io.export_table_column_plans.get(t) {
                opts.column_plans = plans.clone();
            }
        }
        opts
    }

    /// 一键套用导出交付预设
    pub(crate) fn apply_export_preset(
        &mut self,
        preset: ExportStudioPreset,
        cx: &mut Context<Self>,
    ) {
        match preset {
            ExportStudioPreset::GovMaskedXlsx => {
                self.io.folio_export_format = ExportFormat::Xlsx;
                self.io.folio_export_excel_per_file = false;
                self.io.export_mask_secret = true;
                self.io.export_options.drop_secret_columns = false;
                self.io.export_options.row_limit = None;
                self.show_ephemeral_toast("已应用「政企脱敏交付」：Excel 多表工作簿 + 涉密柔化", cx);
            }
            ExportStudioPreset::AnalyticsParquet => {
                self.io.folio_export_format = ExportFormat::Parquet;
                self.io.export_options.parquet_compression = ExportParquetCompression::Zstd;
                self.io.export_mask_secret = false;
                self.io.export_options.drop_secret_columns = false;
                self.io.export_options.row_limit = None;
                self.show_ephemeral_toast("已应用「分析归档」：Parquet ZSTD 高压列存", cx);
            }
            ExportStudioPreset::LegacyGb18030Csv => {
                self.io.folio_export_format = ExportFormat::Csv;
                self.io.export_options.csv_encoding = ExportCsvEncoding::Gb18030;
                self.io.export_options.csv_delimiter = ExportCsvDelimiter::Comma;
                self.io.export_options.csv_utf8_bom = false;
                self.show_ephemeral_toast("已应用「财务兼容 CSV」：国标 GB18030 逗号分隔", cx);
            }
            ExportStudioPreset::StreamingJsonlSafe => {
                self.io.folio_export_format = ExportFormat::Json;
                self.io.export_options.json_style = ExportJsonStyle::JsonLines;
                self.io.export_options.drop_secret_columns = true;
                self.io.export_mask_secret = true;
                self.show_ephemeral_toast("已应用「安全 JSONL」：逐行 NDJSON + 物理剔除涉密列", cx);
            }
        }
        cx.notify();
    }

    /// 导出工作台统一主执行入口（支持单表/按列拆分/多 Sheet 工作簿/分表目录，完整透传全部高级参数）
    pub(crate) fn trigger_studio_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_export_col_alias(cx);
        let selected_tables: Vec<TableRef> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .map(|c| c.table_ref.clone())
            .collect();
        if selected_tables.is_empty() {
            self.show_ephemeral_toast("请先在左侧清单勾选至少一张待导出的数据表", cx);
            return;
        }
        let db_stem = self.snapshot.workspace_kind.display_title();
        let cur_fmt = self.io.folio_export_format;

        // 单表且启用按列智能拆分
        if selected_tables.len() == 1
            && let Some(split_col) = self.io.export_split_column.clone().filter(|col| {
                self.io
                    .export_inspect_page
                    .as_ref()
                    .is_some_and(|p| p.columns.iter().any(|c| c.name == *col))
            })
        {
            let tbl = &selected_tables[0];
            let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
            let opts = self.build_effective_export_options(Some(tbl));
            let mode = if self.io.export_split_per_file {
                SplitExportMode::PerGroupFiles
            } else {
                SplitExportMode::MultiSheetWorkbook
            };
            self.pick_and_export_split_with_options(
                sql,
                tbl.name.clone(),
                split_col,
                mode,
                opts,
                Some(tbl.clone()),
                window,
                cx,
            );
            return;
        }

        // 单表直出
        if selected_tables.len() == 1 {
            let tbl = selected_tables[0].clone();
            let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
            let opts = self.build_effective_export_options(Some(&tbl));
            self.pick_and_export_query_with_options(
                sql,
                tbl.name.clone(),
                opts,
                Some(tbl),
                window,
                cx,
            );
            return;
        }

        // 多表：XLSX 合并多 Sheet 工作簿 vs 独立文件目录
        let base_opts = self.build_effective_export_options(None);
        let plans_map = self.io.export_table_column_plans.clone();
        if cur_fmt == ExportFormat::Xlsx && !self.io.folio_export_excel_per_file {
            self.pick_and_export_workbook_with_options(
                selected_tables,
                db_stem,
                base_opts,
                plans_map,
                window,
                cx,
            );
        } else {
            self.pick_and_export_directory_with_options(
                selected_tables,
                base_opts,
                plans_map,
                window,
                cx,
            );
        }
    }

    pub(crate) fn pick_and_export_query_with_options(
        &mut self,
        sql: String,
        default_stem: String,
        options: ExportOptions,
        focused_table: Option<TableRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let format = options.format;
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}.{}", default_stem, format.extension());
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut target_path))) = rx.await else {
                return;
            };
            if target_path.extension().is_none() {
                target_path.set_extension(format.extension());
            }
            let mut op_id = None;
            let _ = this.update_in(cx, |this, _, cx| {
                op_id = Some(this.begin_heavy_op(
                    format!("正在导出 {}…", format.short_name()),
                    HeavyOpKind::Export,
                    cx,
                ));
            });
            let path_bg = target_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    kernel.export_query_independent(&sql, &path_bg, &options, focused_table.as_ref())
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = op_id {
                    this.end_heavy_op(id, cx);
                }
                match res {
                    Ok(receipt) => {
                        this.snapshot.last_export_receipt = Some(receipt.clone());
                        let fname = target_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("文件");
                        this.show_ephemeral_toast(
                            format!(
                                "已导出 {} 至「{}」（{} 毫秒）",
                                format_cn_rows(receipt.row_count),
                                fname,
                                receipt.elapsed_ms
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                            this.show_ephemeral_toast("已安全停止导出任务", cx);
                        } else {
                            this.show_error_toast(format!("导出失败：{}", msg), cx);
                        }
                    }
                }
            });
        }));
    }

    pub(crate) fn pick_and_export_workbook_with_options(
        &mut self,
        tables: Vec<TableRef>,
        default_stem: String,
        base_options: ExportOptions,
        per_table_plans: HashMap<TableRef, Vec<ExportColumnPlan>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tbl_count = tables.len();
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}_交付工作簿.xlsx", default_stem);
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut target_path))) = rx.await else {
                return;
            };
            if target_path.extension().is_none() {
                target_path.set_extension("xlsx");
            }
            let mut op_id = None;
            let _ = this.update_in(cx, |this, _, cx| {
                op_id = Some(this.begin_heavy_op(
                    format!("正在导出 {} 张表工作簿…", tbl_count),
                    HeavyOpKind::Export,
                    cx,
                ));
            });
            let path_bg = target_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    kernel.export_tables_workbook_independent(
                        &tables,
                        &path_bg,
                        &base_options,
                        &per_table_plans,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = op_id {
                    this.end_heavy_op(id, cx);
                }
                match res {
                    Ok(receipt) => {
                        this.snapshot.last_export_receipt = Some(receipt.clone());
                        let fname = target_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("工作簿.xlsx");
                        this.show_ephemeral_toast(
                            format!(
                                "已导出 {} 张表（共 {}）至「{}」（{} 毫秒）",
                                tbl_count,
                                format_cn_rows(receipt.row_count),
                                fname,
                                receipt.elapsed_ms
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => this.show_error_toast(format!("批量导出失败：{}", e), cx),
                }
            });
        }));
    }

    pub(crate) fn pick_and_export_directory_with_options(
        &mut self,
        tables: Vec<TableRef>,
        base_options: ExportOptions,
        per_table_plans: HashMap<TableRef, Vec<ExportColumnPlan>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tbl_count = tables.len();
        let fmt = base_options.format;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                format!("选择导出 {} 张表（{}）的目标文件夹", tbl_count, fmt.short_name()).into(),
            ),
        });
        let kernel = self.kernel.clone();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(target_dir) = paths.into_iter().next() else {
                return;
            };
            let mut op_id = None;
            let _ = this.update_in(cx, |this, _, cx| {
                op_id = Some(this.begin_heavy_op(
                    format!("正在批量导出 {}…", fmt.short_name()),
                    HeavyOpKind::Export,
                    cx,
                ));
            });
            let dir_bg = target_dir.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    kernel.export_tables_to_directory_independent(
                        &tables,
                        &dir_bg,
                        &base_options,
                        &per_table_plans,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = op_id {
                    this.end_heavy_op(id, cx);
                }
                match res {
                    Ok(receipt) => {
                        this.snapshot.last_export_receipt = Some(receipt.clone());
                        let dname = target_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("目标目录");
                        this.show_ephemeral_toast(
                            format!(
                                "已导出 {} 张表（共 {}）至「{}」（{} 毫秒）",
                                tbl_count,
                                format_cn_rows(receipt.row_count),
                                dname,
                                receipt.elapsed_ms
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => this.show_error_toast(format!("批量导出失败：{}", e), cx),
                }
            });
        }));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pick_and_export_split_with_options(
        &mut self,
        sql: String,
        default_stem: String,
        split_column: String,
        mode: SplitExportMode,
        options: ExportOptions,
        focused_table: Option<TableRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kernel = self.kernel.clone();
        let col_lbl = split_column.clone();
        let is_dir = mode == SplitExportMode::PerGroupFiles;
        let dir_rx = is_dir.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(format!("选择按「{}」拆分导出的目标文件夹", col_lbl).into()),
            })
        });
        let file_rx = (!is_dir).then(|| {
            let dir = dirs::desktop_dir()
                .or_else(dirs::document_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            cx.prompt_for_new_path(&dir, Some(&format!("{}_按{}拆分.xlsx", default_stem, col_lbl)))
        });
        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            let target_opt = if let Some(rx) = dir_rx {
                rx.await
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .and_then(|v| v.into_iter().next())
            } else if let Some(rx) = file_rx {
                rx.await.ok().and_then(|r| r.ok()).flatten().map(|mut p| {
                    if p.extension().is_none() {
                        p.set_extension("xlsx");
                    }
                    p
                })
            } else {
                None
            };
            let Some(target) = target_opt else {
                return;
            };
            let mut op_id = None;
            let _ = this.update_in(cx, |this, _, cx| {
                op_id = Some(this.begin_heavy_op(
                    format!("正在按「{}」拆分导出…", col_lbl),
                    HeavyOpKind::Export,
                    cx,
                ));
            });
            let (t_bg, c_bg) = (target.clone(), split_column.clone());
            let res = cx
                .background_executor()
                .spawn(async move {
                    kernel.export_query_split_by_column_independent(
                        &sql,
                        &c_bg,
                        mode,
                        &t_bg,
                        &options,
                        focused_table.as_ref(),
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = op_id {
                    this.end_heavy_op(id, cx);
                }
                match res {
                    Ok((receipt, groups)) => {
                        this.snapshot.last_export_receipt = Some(receipt.clone());
                        let name = target
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("拆分结果");
                        this.show_ephemeral_toast(
                            format!(
                                "已按「{}」拆分为 {} 组（共 {}）至「{}」（{} 毫秒）",
                                col_lbl,
                                groups,
                                format_cn_rows(receipt.row_count),
                                name,
                                receipt.elapsed_ms
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                    Err(e) => this.show_error_toast(format!("按列拆分导出失败：{}", e), cx),
                }
            });
        }));
    }
}
