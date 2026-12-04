//! 工作区 · 数据库打开/保存/挂载、文件与剪贴板导入及独立通道流式导出

use std::path::PathBuf;

use aurry_proto::{ExportFormat, ExportOptions, SpatialStage, TableRef, WorkbenchAction};
use aurry_storage::cn_format::format_cn_rows;
use aurry_storage::is_supported_tabular_path;
use gpui_kit::*;

use crate::workspace::{AurryWorkspace, HeavyOpKind};

impl AurryWorkspace {
    pub(crate) fn pick_and_open_user_db(
        &mut self,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if create {
            let dir = dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let rx = cx.prompt_for_new_path(&dir, Some("工作库.duckdb"));
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(mut path))) = rx.await {
                    if path.extension().is_none() {
                        path.set_extension("duckdb");
                    }
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.apply_action(
                            WorkbenchAction::OpenUserDatabase { path, create: true },
                            "用户",
                            window,
                            cx,
                        );
                    });
                }
            })
            .detach();
        } else {
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("选择本地数据库文件".into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(paths))) = rx.await
                    && let Some(path) = paths.into_iter().next()
                {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.apply_action(
                            WorkbenchAction::OpenUserDatabase {
                                path,
                                create: false,
                            },
                            "用户",
                            window,
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn pick_and_save_memory_db(
        &mut self,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&dir, Some("未命名工作库.duckdb"));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut path))) = rx.await {
                if path.extension().is_none() {
                    path.set_extension("duckdb");
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    this.apply_action(
                        WorkbenchAction::SaveMemoryToUserDatabase { path },
                        "用户",
                        window,
                        cx,
                    );
                    if close_after {
                        *this.allow_immediate_close.lock() = true;
                        window.remove_window();
                    } else {
                        this.show_ephemeral_toast("已落盘保存为本地用户库", cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn pick_and_attach_external(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("选择一个或多个协同数据库（.duckdb / .sqlite）".into()),
        });
        let kernel = self.kernel.clone();
        self.tasks.action_slot.replace(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let res = kernel
                    .call(move |k| {
                        let mut mounted = 0usize;
                        let mut first_err: Option<String> = None;
                        for path in paths {
                            match k.dispatch(
                                WorkbenchAction::AttachExternalDatabase {
                                    path,
                                    alias: None,
                                    read_only: true,
                                },
                                "用户",
                            ) {
                                Ok(()) => mounted += 1,
                                Err(e) => {
                                    if first_err.is_none() {
                                        first_err = Some(e.to_string());
                                    }
                                }
                            }
                        }
                        if mounted == 0
                            && let Some(err) = first_err
                        {
                            anyhow::bail!("{}", err);
                        }
                        let snap = k.snapshot()?;
                        Ok::<_, anyhow::Error>((snap, mounted, first_err))
                    })
                    .await
                    .and_then(|inner| inner);

                let _ = this.update_in(cx, |this, window, cx| match res {
                    Ok((snap, mounted, partial_err)) => {
                        this.finish_apply_action(
                            Ok(snap),
                            false,
                            false,
                            false,
                            true,
                            false,
                            true,
                            window,
                            cx,
                        );
                        if let Some(err) = partial_err {
                            this.show_ephemeral_toast(
                                format!("已挂载 {} 个协同库（部分跳过：{}）", mounted, err),
                                cx,
                            );
                        } else if mounted == 1 {
                            this.show_ephemeral_toast(
                                "已挂载协同数据库（默认只读，可在左上角菜单一键切换读写）",
                                cx,
                            );
                        } else {
                            this.show_ephemeral_toast(
                                format!("已批量挂载 {} 个协同数据库", mounted),
                                cx,
                            );
                        }
                    }
                    Err(e) => {
                        this.show_ephemeral_toast(format!("挂载失败：{}", e), cx);
                    }
                });
            }
        }));
    }

    /// M3：唤起系统原生异步文件选择器导入表格文件（Windows 严禁同时置 `directories=true` 触发 FOS_PICKFOLDERS 隐藏全部文件）
    pub(crate) fn pick_and_import_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let allow_mixed_dirs = cx.can_select_mixed_files_and_dirs();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: allow_mixed_dirs,
            multiple: true,
            prompt: Some(
                if allow_mixed_dirs {
                    "选择要导入的 Excel / WPS (.et) / CSV / Parquet / JSON / ZIP 或文件夹"
                } else {
                    "选择要导入的 Excel / WPS (.et) / CSV / Parquet / JSON / ZIP 文件"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) if !paths.is_empty() => {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.stage_selected_import_paths(paths, window, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.show_error_toast(format!("打开文件选择器失败：{}", err), cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    /// Windows 专用整文件夹批量导入选择器（补充 Windows 无法同时混选文件与目录的系统限制）
    pub(crate) fn pick_and_import_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("选择包含表格数据的文件夹（自动递归扫描导入）".into()),
        });
        cx.spawn_in(window, async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) if !paths.is_empty() => {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.stage_selected_import_paths(paths, window, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.show_error_toast(format!("打开文件夹选择器失败：{}", err), cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    /// M3：将剪贴板内容（Excel / WPS / 网页复制的表格）直接送入零向导预演区
    pub(crate) fn import_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            self.show_ephemeral_toast("剪贴板为空，请先复制表格数据", cx);
            return;
        };
        let Some(text) = item.text() else {
            self.show_ephemeral_toast("剪贴板中未检测到文本表格数据", cx);
            return;
        };
        self.apply_action(
            WorkbenchAction::StageClipboardText {
                text: text.to_string(),
                suggested_name: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// M3：异步后台解析暂存用户选定或拖入的文件列表（独立 `import_slot` 保护，绝不被其他 UI 动作误取消导致无法进入导入页）
    pub(crate) fn stage_selected_import_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_ephemeral_toast("正在解析表格文件并做智能体检…", cx);
        let op_id = self.begin_heavy_op("正在解析导入文件…", HeavyOpKind::Write, cx);
        let kernel = self.kernel.clone();
        let gen_id = self.tasks.import_slot.begin().generation;
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = kernel
                .dispatch_and_snapshot(WorkbenchAction::StageImportFiles { paths }, "用户")
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.end_heavy_op(op_id, cx);
                if !this.tasks.import_slot.is_current(gen_id) {
                    return;
                }
                this.tasks.import_slot.finish(gen_id);
                match res {
                    Ok((snap, _pool)) => {
                        let table_cnt = snap
                            .import_session
                            .as_ref()
                            .map(|s| s.tables.len())
                            .unwrap_or(0);
                        let locked_cnt = snap
                            .import_session
                            .as_ref()
                            .map(|s| s.locked_files.len())
                            .unwrap_or(0);
                        if matches!(
                            snap.stage,
                            SpatialStage::Folio | SpatialStage::Sheet | SpatialStage::ImportStaging
                        ) {
                            this.base_stage = snap.stage.clone();
                        }
                        this.snapshot = snap;
                        this.db_menu_open = false;
                        this.io.export_popover_open = false;
                        this.io.folio_export_popover_open = false;
                        this.io.import_schema_popover_open = false;
                        this.agent.agent_floating_bubble_open = false;
                        this.sheet.sheet_search_open = false;
                        this.sheet.column_spotlight_open = false;
                        this.close_confirm_open = false;
                        this.sync_import_inputs_from_snapshot(window, cx);
                        if locked_cnt > 0 && table_cnt == 0 {
                            this.show_ephemeral_toast(
                                format!("检测到 {} 个加密表格，请输入打开口令", locked_cnt),
                                cx,
                            );
                        } else if table_cnt == 1 && locked_cnt == 0 {
                            this.show_ephemeral_toast("解析完成，可直接核对表名并点击「确认导入」", cx);
                        } else {
                            this.show_ephemeral_toast(
                                format!("已识别 {} 张待入库数据表", table_cnt),
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.show_error_toast(format!("导入解析受阻：{}", err), cx);
                    }
                }
            });
        });
        self.tasks.import_slot.attach(gen_id, task);
    }

    /// M3：唤起系统原生保存框，通过独立零写锁 `export_conn` 单遍流式导出当前查询/单表结果
    /// （支持 CSV/Parquet/JSON 原生 COPY 及 constant_memory XLSX，随时可点顶栏「停止」秒级中断）
    pub(crate) fn pick_and_export_query(
        &mut self,
        sql: String,
        default_stem: String,
        format: ExportFormat,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.io.export_popover_open = false;
        self.io.folio_export_popover_open = false;
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}.{}", default_stem, format.extension());
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();
        let focused_table = self.snapshot.focused_table.clone();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut target_path))) = rx.await {
                if target_path.extension().is_none() {
                    target_path.set_extension(format.extension());
                }
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在导出 {}…", format.short_name());
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!("正在流式导出 {}…（可随时点击右上角「停止」）", format.label_cn()),
                        cx,
                    );
                });

                let options = ExportOptions {
                    format,
                    csv_utf8_bom: true,
                    mask_secret_columns,
                    sheet_name: Some(default_stem.clone()),
                };
                let path_clone = target_path.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_query_independent(
                            &sql,
                            &path_clone,
                            &options,
                            focused_table.as_ref(),
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
                    }
                    match res {
                        Ok(receipt) => {
                            this.snapshot.last_export_receipt = Some(receipt.clone());
                            let fname = target_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("文件");
                            if format == ExportFormat::Xlsx && receipt.row_count >= 1_048_575 {
                                this.show_ephemeral_toast(
                                    format!(
                                        "已导出至「{}」（达 Excel 单表上限 104.8 万行，全量建议改用 Parquet/CSV）",
                                        fname
                                    ),
                                    cx,
                                );
                            } else {
                                this.show_ephemeral_toast(
                                    format!(
                                        "已导出 {} 至「{}」（{} 毫秒）",
                                        format_cn_rows(receipt.row_count),
                                        fname,
                                        receipt.elapsed_ms
                                    ),
                                    cx,
                                );
                            }
                            cx.notify();
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止导出任务", cx);
                            } else {
                                this.show_ephemeral_toast(format!("导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    /// M3：通过独立零写锁 `export_conn` 将多张选定表流式导出至同一份多 Sheet Excel 工作簿
    pub(crate) fn pick_and_export_tables_workbook(
        &mut self,
        tables: Vec<TableRef>,
        default_stem: String,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tables.is_empty() {
            return;
        }
        self.io.folio_export_popover_open = false;
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}_导出.xlsx", default_stem);
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();
        let tbl_count = tables.len();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut target_path))) = rx.await {
                if target_path.extension().is_none() {
                    target_path.set_extension("xlsx");
                }
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在导出 {} 张表…", tbl_count);
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!("正在将 {} 张表流式写入 Excel 工作簿…", tbl_count),
                        cx,
                    );
                });
                let path_clone = target_path.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_tables_workbook_independent(
                            &tables,
                            &path_clone,
                            mask_secret_columns,
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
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
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止批量导出", cx);
                            } else {
                                this.show_ephemeral_toast(format!("批量导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    /// M3：通过独立零写锁 `export_conn` 将多张选定表分别流式导出至目标文件夹
    pub(crate) fn pick_and_export_tables_to_directory(
        &mut self,
        tables: Vec<TableRef>,
        format: ExportFormat,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tables.is_empty() {
            return;
        }
        self.io.folio_export_popover_open = false;
        let tbl_count = tables.len();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                format!("选择导出 {} 张表（{}）的目标文件夹", tbl_count, format.short_name())
                    .into(),
            ),
        });
        let kernel = self.kernel.clone();

        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(target_dir) = paths.into_iter().next()
            {
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在批量导出 {}…", format.short_name());
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!(
                            "正在将 {} 张表分别流式导出为 {}…",
                            tbl_count,
                            format.short_name()
                        ),
                        cx,
                    );
                });
                let dir_clone = target_dir.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_tables_to_directory_independent(
                            &tables,
                            &dir_clone,
                            format,
                            mask_secret_columns,
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
                    }
                    match res {
                        Ok(receipt) => {
                            this.snapshot.last_export_receipt = Some(receipt.clone());
                            let dname = target_dir
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("目标文件夹");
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
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止批量导出", cx);
                            } else {
                                this.show_ephemeral_toast(format!("批量导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    pub(crate) fn handle_external_file_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.external_drag_hover = false;
        let dropped: Vec<PathBuf> = paths.paths().to_vec();
        if dropped.is_empty() {
            cx.notify();
            return;
        }
        // 若拖入单个 .duckdb 数据库文件，直接打开用户库；否则全量送入 M3 零向导离线导入预演区！
        if dropped.len() == 1 {
            let first = &dropped[0];
            let ext = first
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "duckdb" | "db" | "ddb") {
                self.apply_action(
                    WorkbenchAction::OpenUserDatabase {
                        path: first.clone(),
                        create: false,
                    },
                    "用户",
                    window,
                    cx,
                );
                return;
            }
        }

        let importable: Vec<PathBuf> = dropped
            .into_iter()
            .filter(|p| p.is_dir() || is_supported_tabular_path(p))
            .collect();
        if importable.is_empty() {
            self.show_error_toast(
                "未识别到支持的格式（支持 Excel / WPS .et / CSV / Parquet / JSON / ZIP / .duckdb）",
                cx,
            );
            return;
        }
        self.stage_selected_import_paths(importable, window, cx);
    }

    /// 跨平台一键在系统文件管理器定位刚导出的文件或目录
    pub(crate) fn reveal_exported_path(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if !path.exists() {
            self.show_error_toast("目标文件或目录已移动或不存在", cx);
            return;
        }
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg("-R").arg(path).spawn();
        #[cfg(target_os = "windows")]
        let res = std::process::Command::new("explorer")
            .arg(if path.is_dir() { path.display().to_string() } else { format!("/select,{}", path.display()) })
            .spawn();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let res = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
        if let Err(e) = res { self.show_error_toast(format!("无法打开文件位置：{}", e), cx); }
    }

    /// M3：通过独立零写锁 `export_conn` 按指定维度列拆分为多 Sheet 工作簿或每组独立文件
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pick_and_export_split_by_column(
        &mut self,
        sql: String,
        default_stem: String,
        split_column: String,
        mode: aurry_proto::SplitExportMode,
        format: ExportFormat,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.io.export_popover_open = false;
        self.io.folio_export_popover_open = false;
        let kernel = self.kernel.clone();
        let focused = self.io.export_inspected_table.clone().or_else(|| self.snapshot.focused_table.clone());
        let col_lbl = split_column.clone();
        let is_dir = mode == aurry_proto::SplitExportMode::PerGroupFiles;
        let dir_rx = is_dir.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false, directories: true, multiple: false,
                prompt: Some(format!("选择按「{}」拆分导出的目标文件夹", col_lbl).into()),
            })
        });
        let file_rx = (!is_dir).then(|| {
            let dir = dirs::desktop_dir().or_else(dirs::document_dir).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
            cx.prompt_for_new_path(&dir, Some(&format!("{}_按{}拆分.xlsx", default_stem, col_lbl)))
        });
        self.tasks.export_slot.replace(cx.spawn_in(window, async move |this, cx| {
            let target_opt = if let Some(rx) = dir_rx {
                rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next())
            } else if let Some(rx) = file_rx {
                rx.await.ok().and_then(|r| r.ok()).flatten().map(|mut p| {
                    if p.extension().is_none() { p.set_extension("xlsx"); }
                    p
                })
            } else { None };
            let Some(target) = target_opt else { return; };
            let mut op_id = None;
            let _ = this.update_in(cx, |this, _, cx| {
                op_id = Some(this.begin_heavy_op(format!("正在按「{}」拆分导出…", col_lbl), HeavyOpKind::Export, cx));
            });
            let (t_bg, c_bg) = (target.clone(), split_column.clone());
            let res = cx.background_executor().spawn(async move {
                kernel.export_query_split_by_column_independent(&sql, &c_bg, mode, format, &t_bg, mask_secret_columns, focused.as_ref())
            }).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = op_id { this.end_heavy_op(id, cx); }
                match res {
                    Ok((receipt, groups)) => {
                        this.snapshot.last_export_receipt = Some(receipt.clone());
                        let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("拆分结果");
                        this.show_ephemeral_toast(format!("已按「{}」拆分为 {} 组（共 {}）至「{}」（{} 毫秒）", col_lbl, groups, format_cn_rows(receipt.row_count), name, receipt.elapsed_ms), cx);
                        cx.notify();
                    }
                    Err(e) => this.show_error_toast(format!("按列拆分导出失败：{}", e), cx),
                }
            });
        }));
    }
}
