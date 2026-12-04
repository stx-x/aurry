//! 导入工作台（Import Studio）— 三栏精密工作台：
//! - 左栏（280px）：100% 专注虚拟待导队列（拼音搜索 + 过滤胶囊 + 全选/反选/清空 + 120 FPS `uniform_list`）
//! - 中栏（flex_1）：四页签实时画布（数据预览 / 字段与清洗 / 合并对齐矩阵 / 多口令批量矩阵解锁台）
//! - 右栏（296px）：独立滚动策略检查器（入库目标 / 表头与解析 / 多表合并策略 / 4 项清洗流水线开关）

use std::ops::Range;
use std::sync::Arc;

use aurry_proto::{
    ImportCleanOptions, ImportConflictPolicy, ImportSession, ImportStorageMode, LockedImportFile,
    StagedImportTable, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::import_studio_tabs::resolved_import_plan;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;
use crate::workspace_io_studio::{ImportCenterTab, ImportQueueFilter};

#[derive(Clone)]
enum QueueEntry {
    Locked(LockedImportFile),
    Table(StagedImportTable),
}

impl AurryWorkspace {
    /// 导入工作台精工顶栏（与全站顶栏严丝合缝：取消 / 库名 / 导入工作台 + 清洗与锁定遥测 + 添加文件/剪贴板/确认导入）
    pub(crate) fn render_import_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ref session) = self.snapshot.import_session else {
            return div().w_full().into_any_element();
        };

        let db_title = self.snapshot.workspace_kind.display_title();
        let selected_count = session.tables.iter().filter(|t| t.selected).count();
        let locked_count = session.locked_files.len();
        let total_selected_rows: u64 = session
            .tables
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.row_count)
            .sum();
        let is_merging = session.merge_into_single && selected_count >= 2;
        let clean_cnt = session.clean_options.active_count();

        let commit_label = if selected_count == 0 {
            if locked_count > 0 {
                "请先解锁文件".to_string()
            } else {
                "请勾选数据表".to_string()
            }
        } else if is_merging {
            format!("合并导入 ({} 表)", selected_count)
        } else if selected_count > 1 {
            format!("确认导入 {} 张表", selected_count)
        } else {
            "确认导入".to_string()
        };

        let commit_bg = if selected_count == 0 {
            pal.surface_subtle
        } else if is_merging {
            pal.pulse
        } else {
            pal.accent
        };
        let commit_fg = if selected_count == 0 {
            pal.ink_muted
        } else if is_merging {
            pal.on_vivid()
        } else {
            pal.accent_fg
        };
        let commit_icon = if is_merging {
            IconName::Merge
        } else {
            IconName::Check
        };

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            // 左段：面包屑 + 关键统计胶囊
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("imp-discard-left")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| s.border_color(pal.accent_border).bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .tooltip(|w, cx| Tooltip::new("放弃本次导入并返回 (ESC)").build(w, cx))
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::DiscardImportSession,
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::ArrowLeft, 12.5, pal.accent))
                            .child("取消"),
                    )
                    .child(div().text_size(ts.caption).text_color(pal.ink_faint).child("/"))
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(150.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child(db_title),
                    )
                    .child(div().text_size(ts.caption).text_color(pal.ink_faint).child("/"))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(vec_icon(IconName::ArrowDownToLine, 13.0, pal.accent))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("导入工作台"),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_secondary)
                            .child(format!(
                                "已选 {}/{} 表 · {}",
                                selected_count,
                                session.tables.len(),
                                format_cn_rows(total_selected_rows)
                            )),
                    )
                    .when(clean_cnt > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.jade_soft)
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.jade_ok)
                                .child(format!("{} 项清洗", clean_cnt)),
                        )
                    })
                    .when(locked_count > 0, |d| {
                        d.child(
                            div()
                                .id("imp-tb-locked-jump")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .px(px(7.5))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.amber_soft)
                                .border_1()
                                .border_color(pal.amber_warn.opacity(0.4))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.io.import_center_tab = ImportCenterTab::UnlockStudio;
                                    cx.notify();
                                }))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.amber_warn)
                                .child(vec_icon(IconName::LockKeyhole, 10.5, pal.amber_warn))
                                .child(format!("{} 待解锁", locked_count)),
                        )
                    }),
            )
            // 右段：追加文件 + 剪贴板 + 确认导入主药丸
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .id("imp-tb-add-files")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(9.5))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| s.bg(pal.surface_hover).border_color(pal.accent_border))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.caption)
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::Plus, 12.0, pal.accent))
                            .child("添加文件"),
                    )
                    .when(!cx.can_select_mixed_files_and_dirs(), |d| {
                        d.child(
                            div()
                                .id("imp-tb-add-folders")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .hover(|s| s.bg(pal.surface_hover).border_color(pal.accent_border))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(ts.caption)
                                .text_color(pal.ink_secondary)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.pick_and_import_folders(win, cx);
                                }))
                                .child(vec_icon(IconName::FolderOpen, 11.5, pal.accent))
                                .child("加文件夹"),
                        )
                    })
                    .child(
                        div()
                            .id("imp-tb-clipboard")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| s.bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .tooltip(|w, cx| Tooltip::new("将剪贴板中的表格直接追加至本次导入").build(w, cx))
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.import_from_clipboard(win, cx);
                            }))
                            .child(vec_icon(IconName::Copy, 11.5, pal.ink_muted))
                            .child("剪贴板"),
                    )
                    .child(
                        div()
                            .id("imp-tb-commit")
                            .h(px(27.0))
                            .px(px(13.0))
                            .rounded_full()
                            .bg(commit_bg)
                            .when(selected_count > 0, |d| {
                                d.cursor_pointer().hover(|s| s.opacity(0.92))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(commit_fg)
                            .when(selected_count > 0, |d| {
                                d.on_click(cx.listener(|this, _, win, cx| {
                                    this.commit_import_col_rename(win, cx);
                                    this.commit_active_import_name_edit(win, cx);
                                    this.apply_action(
                                        WorkbenchAction::CommitImportSession,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }))
                            })
                            .child(vec_icon(commit_icon, 12.5, commit_fg))
                            .child(commit_label),
                    ),
            )
            .into_any_element()
    }

    /// 导入工作台三栏主舞台：左 280px 虚拟队列 | 中 flex_1 四页签画布 | 右 296px 独立滚动检查器
    pub(crate) fn render_import_staging_stage(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(session) = self.snapshot.import_session.clone() else {
            return div().flex_1().bg(pal.canvas).into_any_element();
        };

        let active_staged = session
            .inspected_table_id
            .as_deref()
            .and_then(|id| session.tables.iter().find(|t| t.id == id))
            .or_else(|| session.tables.first())
            .cloned();

        // 智能页签路由：全是加密文件时直入解锁台；已全部解锁时自动回预览台
        let effective_tab = if session.tables.is_empty() && !session.locked_files.is_empty() {
            ImportCenterTab::UnlockStudio
        } else if self.io.import_center_tab == ImportCenterTab::UnlockStudio
            && session.locked_files.is_empty()
        {
            ImportCenterTab::Preview
        } else {
            self.io.import_center_tab
        };

        let left_rail = self.render_import_queue_rail(
            &session,
            active_staged.as_ref().map(|t| t.id.as_str()),
            effective_tab,
            pal,
            ts,
            cx,
        );
        let center_stage = self.render_import_center_stage(
            &session,
            active_staged.as_ref(),
            effective_tab,
            pal,
            ts,
            cx,
        );
        let right_inspector = self.render_import_right_inspector(
            &session,
            active_staged.as_ref(),
            pal,
            ts,
            cx,
        );

        let schema_popover = self.io.import_schema_popover_open.then(|| {
            active_staged
                .as_ref()
                .map(|st| self.render_import_schema_popover(&session, st, pal, ts, cx))
        }).flatten();

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .bg(pal.canvas)
            .flex()
            .child(left_rail)
            .child(center_stage)
            .child(right_inspector)
            .when_some(schema_popover, |el, pop| el.child(pop))
            .into_any_element()
    }

    /// Zone 1：280px 左栏 — 100% 专注待导文件与加密文件虚拟队列（绝不被配置卡片挤压！）
    fn render_import_queue_rail(
        &self,
        session: &ImportSession,
        active_id: Option<&str>,
        effective_tab: ImportCenterTab,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let query = self.io.import_search_input.read(cx).value().trim().to_string();
        let filter = self.io.import_queue_filter;
        let total_tables = session.tables.len();
        let selected_cnt = session.tables.iter().filter(|t| t.selected).count();
        let locked_cnt = session.locked_files.len();
        let total_selected_rows: u64 = session
            .tables
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.row_count)
            .sum();

        // 组装过滤后的队列条目（加密文件置顶提示，随后为全部暂存表）
        let mut entries: Vec<QueueEntry> = Vec::with_capacity(locked_cnt + total_tables);
        if matches!(filter, ImportQueueFilter::All | ImportQueueFilter::Locked) {
            for lf in &session.locked_files {
                if query.is_empty() || matches_pinyin_text(&lf.file_name, &query) {
                    entries.push(QueueEntry::Locked(lf.clone()));
                }
            }
        }
        if matches!(filter, ImportQueueFilter::All | ImportQueueFilter::Selected) {
            for tbl in &session.tables {
                if filter == ImportQueueFilter::Selected && !tbl.selected {
                    continue;
                }
                let matched = query.is_empty()
                    || matches_pinyin_text(&tbl.target_table_name, &query)
                    || matches_pinyin_text(&tbl.source_file_name, &query)
                    || tbl
                        .sheet_name
                        .as_deref()
                        .is_some_and(|sn| matches_pinyin_text(sn, &query));
                if matched {
                    entries.push(QueueEntry::Table(tbl.clone()));
                }
            }
        }

        let match_badge = (!query.is_empty()).then(|| format!("{} 项", entries.len()));
        let entries_arc = Arc::new(entries);
        let entry_len = entries_arc.len();
        let active_id_owned = active_id.map(str::to_string);
        let in_unlock_tab = effective_tab == ImportCenterTab::UnlockStudio;

        let list_view = if entry_len == 0 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .px(px(16.0))
                .child(vec_icon(IconName::Search, 18.0, pal.ink_faint))
                .child(
                    div()
                        .text_size(ts.caption)
                        .text_color(pal.ink_muted)
                        .child("没有匹配的待导入条目"),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    uniform_list(
                        "import-studio-queue-list",
                        entry_len,
                        cx.processor(move |_this, range: Range<usize>, _win, cx| {
                            let mut out = Vec::with_capacity(range.len());
                            for idx in range {
                                match &entries_arc[idx] {
                                    QueueEntry::Locked(lf) => {
                                        let rm_id = lf.id.clone();
                                        out.push(
                                            div()
                                                .px(px(8.0))
                                                .py(px(3.0))
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!("imp-q-lk-{}", idx)))
                                                        .cursor_pointer()
                                                        .px(px(9.0))
                                                        .py(px(8.0))
                                                        .rounded(px(9.0))
                                                        .bg(if in_unlock_tab {
                                                            pal.amber_soft
                                                        } else {
                                                            pal.surface_subtle
                                                        })
                                                        .border_1()
                                                        .border_color(pal.amber_warn.opacity(
                                                            if in_unlock_tab { 0.6 } else { 0.32 },
                                                        ))
                                                        .hover(|s| s.bg(pal.amber_soft))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.io.import_center_tab =
                                                                ImportCenterTab::UnlockStudio;
                                                            cx.notify();
                                                        }))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(vec_icon(
                                                            IconName::LockKeyhole,
                                                            13.5,
                                                            pal.amber_warn,
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(1.5))
                                                                .child(
                                                                    div()
                                                                        .overflow_hidden()
                                                                        .whitespace_nowrap()
                                                                        .text_ellipsis()
                                                                        .text_size(ts.caption)
                                                                        .font_weight(FontWeight::MEDIUM)
                                                                        .text_color(pal.ink_primary)
                                                                        .child(lf.file_name.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(10.0))
                                                                        .text_color(pal.amber_warn)
                                                                        .child("已加密 · 点击前往批量解锁台"),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!("imp-q-lk-rm-{}", idx)))
                                                                .cursor_pointer()
                                                                .size(px(20.0))
                                                                .rounded(px(5.0))
                                                                .hover(|s| s.bg(pal.cinnabar_soft))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                                    cx.stop_propagation();
                                                                    this.apply_action(
                                                                        WorkbenchAction::RemoveLockedImportFile {
                                                                            id: rm_id.clone(),
                                                                        },
                                                                        "用户",
                                                                        win,
                                                                        cx,
                                                                    );
                                                                }))
                                                                .child(vec_icon(IconName::X, 10.5, pal.ink_muted)),
                                                        ),
                                                )
                                                .into_any_element(),
                                        );
                                    }
                                    QueueEntry::Table(tbl) => {
                                        let is_active = !in_unlock_tab
                                            && active_id_owned.as_deref() == Some(tbl.id.as_str());
                                        let tid_sel = tbl.id.clone();
                                        let tid_chk = tbl.id.clone();
                                        let tid_rm = tbl.id.clone();
                                        let is_checked = tbl.selected;
                                        let is_zero_copy = tbl.storage_mode
                                            == ImportStorageMode::ZeroCopyExternalView
                                            && tbl.supports_zero_copy_link;
                                        let kept_cols = tbl
                                            .columns
                                            .iter()
                                            .filter(|c| {
                                                resolved_import_plan(tbl, c)
                                                    .map(|p| p.include)
                                                    .unwrap_or(true)
                                            })
                                            .count();
                                        let sub_source = match &tbl.sheet_name {
                                            Some(sn) => format!("{} · {}", tbl.source_file_name, sn),
                                            None => tbl.source_file_name.clone(),
                                        };

                                        out.push(
                                            div()
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!("imp-q-tbl-{}", idx)))
                                                        .cursor_pointer()
                                                        .px(px(9.0))
                                                        .py(px(8.0))
                                                        .rounded(px(9.0))
                                                        .bg(if is_active {
                                                            pal.accent_soft
                                                        } else {
                                                            Hsla::transparent_black()
                                                        })
                                                        .border_1()
                                                        .border_color(if is_active {
                                                            pal.accent_border
                                                        } else {
                                                            Hsla::transparent_black()
                                                        })
                                                        .hover(|s| {
                                                            if is_active {
                                                                s
                                                            } else {
                                                                s.bg(pal.surface_hover)
                                                            }
                                                        })
                                                        .on_click(cx.listener(move |this, _, win, cx| {
                                                            this.commit_import_col_rename(win, cx);
                                                            this.commit_active_import_name_edit(win, cx);
                                                            if this.io.import_center_tab
                                                                == ImportCenterTab::UnlockStudio
                                                            {
                                                                this.io.import_center_tab =
                                                                    ImportCenterTab::Preview;
                                                            }
                                                            this.apply_action(
                                                                WorkbenchAction::InspectStagedTable {
                                                                    id: Some(tid_sel.clone()),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        }))
                                                        .flex()
                                                        .items_start()
                                                        .gap(px(8.0))
                                                        // 勾选框
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!("imp-q-chk-{}", idx)))
                                                                .pt(px(2.0))
                                                                .flex_shrink_0()
                                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                                    cx.stop_propagation()
                                                                })
                                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                                    cx.stop_propagation();
                                                                    this.apply_action(
                                                                        WorkbenchAction::UpdateStagedImport {
                                                                            id: tid_chk.clone(),
                                                                            target_name: None,
                                                                            target_schema: None,
                                                                            selected: Some(!is_checked),
                                                                            header_row_idx: None,
                                                                        },
                                                                        "用户",
                                                                        win,
                                                                        cx,
                                                                    );
                                                                }))
                                                                .child(
                                                                    div()
                                                                        .size(px(15.0))
                                                                        .rounded(px(4.5))
                                                                        .bg(if is_checked {
                                                                            pal.accent
                                                                        } else {
                                                                            pal.surface
                                                                        })
                                                                        .border_1()
                                                                        .border_color(if is_checked {
                                                                            pal.accent
                                                                        } else {
                                                                            pal.border_strong
                                                                        })
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .when(is_checked, |d| {
                                                                            d.child(vec_icon(
                                                                                IconName::Check,
                                                                                9.5,
                                                                                pal.accent_fg,
                                                                            ))
                                                                        }),
                                                                ),
                                                        )
                                                        // 中部表名与元数据
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(3.0))
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(5.0))
                                                                        .child(
                                                                            div()
                                                                                .flex_1()
                                                                                .min_w_0()
                                                                                .overflow_hidden()
                                                                                .whitespace_nowrap()
                                                                                .text_ellipsis()
                                                                                .text_size(ts.caption)
                                                                                .font_weight(if is_active {
                                                                                    FontWeight::SEMIBOLD
                                                                                } else {
                                                                                    FontWeight::MEDIUM
                                                                                })
                                                                                .text_color(if is_checked {
                                                                                    pal.ink_primary
                                                                                } else {
                                                                                    pal.ink_muted
                                                                                })
                                                                                .child(tbl.target_table_name.clone()),
                                                                        )
                                                                        .when(tbl.has_secret_columns, |d| {
                                                                            d.child(vec_icon(
                                                                                IconName::LockKeyhole,
                                                                                10.5,
                                                                                pal.cinnabar_danger,
                                                                            ))
                                                                        })
                                                                        .when(is_zero_copy, |d| {
                                                                            d.child(vec_icon(
                                                                                IconName::Link2,
                                                                                10.5,
                                                                                pal.jade_ok,
                                                                            ))
                                                                        }),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(5.0))
                                                                        .child(
                                                                            div()
                                                                                .flex_shrink_0()
                                                                                .px(px(4.5))
                                                                                .py(px(0.5))
                                                                                .rounded(px(3.5))
                                                                                .bg(pal.surface_subtle)
                                                                                .text_size(px(9.5))
                                                                                .text_color(pal.ink_muted)
                                                                                .child(tbl.source_format.clone()),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .flex_1()
                                                                                .min_w_0()
                                                                                .overflow_hidden()
                                                                                .whitespace_nowrap()
                                                                                .text_ellipsis()
                                                                                .font_features(tabular_nums())
                                                                                .text_size(px(10.0))
                                                                                .text_color(pal.ink_muted)
                                                                                .child(format!(
                                                                                    "{} · {}/{}列",
                                                                                    format_cn_rows(tbl.row_count),
                                                                                    kept_cols,
                                                                                    tbl.column_count
                                                                                )),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .overflow_hidden()
                                                                        .whitespace_nowrap()
                                                                        .text_ellipsis()
                                                                        .text_size(px(9.5))
                                                                        .text_color(pal.ink_faint)
                                                                        .child(sub_source),
                                                                ),
                                                        )
                                                        // 移出按钮
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!("imp-q-rm-{}", idx)))
                                                                .cursor_pointer()
                                                                .size(px(20.0))
                                                                .flex_shrink_0()
                                                                .rounded(px(5.0))
                                                                .hover(|s| s.bg(pal.cinnabar_soft))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                                    cx.stop_propagation()
                                                                })
                                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                                    cx.stop_propagation();
                                                                    this.apply_action(
                                                                        WorkbenchAction::RemoveStagedImport {
                                                                            id: tid_rm.clone(),
                                                                        },
                                                                        "用户",
                                                                        win,
                                                                        cx,
                                                                    );
                                                                }))
                                                                .child(vec_icon(IconName::X, 10.5, pal.ink_faint)),
                                                        ),
                                                )
                                                .into_any_element(),
                                        );
                                    }
                                }
                            }
                            out
                        }),
                    )
                    .size_full()
                    .track_scroll(&self.io.import_queue_scroll_handle),
                )
                .child(
                    Scrollbar::vertical(&self.io.import_queue_scroll_handle)
                        .mode(ScrollbarMode::Scrolling),
                )
                .into_any_element()
        };

        div()
            .w(px(280.0))
            .flex_shrink_0()
            .h_full()
            .bg(pal.surface)
            .border_r_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            // 搜索框 + 过滤胶囊 + 全选/清空操作条
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(10.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(render_precision_search_box(
                        "imp-queue-search",
                        &self.io.import_search_input,
                        pal.accent,
                        match_badge,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(self.render_import_filter_pill(
                                "imp-qf-all",
                                format!("全部 {}", total_tables + locked_cnt),
                                ImportQueueFilter::All,
                                pal.accent,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_import_filter_pill(
                                "imp-qf-sel",
                                format!("已选 {}", selected_cnt),
                                ImportQueueFilter::Selected,
                                pal.jade_ok,
                                pal,
                                ts,
                                cx,
                            ))
                            .when(locked_cnt > 0, |d| {
                                d.child(self.render_import_filter_pill(
                                    "imp-qf-lk",
                                    format!("加密 {}", locked_cnt),
                                    ImportQueueFilter::Locked,
                                    pal.amber_warn,
                                    pal,
                                    ts,
                                    cx,
                                ))
                            }),
                    )
                    .when(total_tables > 1, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_muted)
                                        .child("批量勾选"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("imp-q-sel-all")
                                                .cursor_pointer()
                                                .text_size(px(10.5))
                                                .text_color(pal.accent)
                                                .hover(|s| s.opacity(0.8))
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::ToggleAllStagedImports {
                                                            selected: true,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("全选"),
                                        )
                                        .child(
                                            div()
                                                .id("imp-q-sel-none")
                                                .cursor_pointer()
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::ToggleAllStagedImports {
                                                            selected: false,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("清空"),
                                        ),
                                ),
                        )
                    }),
            )
            // 虚拟滚动队列主体（占有绝大部分高度！）
            .child(list_view)
            // 底部极简 1 行汇总
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(34.0))
                    .px(px(12.0))
                    .bg(pal.surface_subtle)
                    .border_t_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .font_features(tabular_nums())
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(format!("已勾选 {} / {} 张表", selected_cnt, total_tables))
                    .child(format_cn_rows(total_selected_rows)),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_import_filter_pill(
        &self,
        id: &'static str,
        label: String,
        target: ImportQueueFilter,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.io.import_queue_filter == target;
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .h(px(23.0))
            .rounded(px(6.0))
            .bg(if active {
                tint.opacity(if pal.is_dark { 0.22 } else { 0.14 })
            } else {
                pal.surface_subtle
            })
            .border_1()
            .border_color(if active {
                tint.opacity(0.45)
            } else {
                pal.hairline
            })
            .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
            .flex()
            .items_center()
            .justify_center()
            .font_features(tabular_nums())
            .text_size(ts.micro)
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active { tint } else { pal.ink_muted })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.io.import_queue_filter = target;
                cx.notify();
            }))
            .child(label)
    }

    /// Zone 2：中栏四页签交互画布容器
    fn render_import_center_stage(
        &self,
        session: &ImportSession,
        active_staged: Option<&StagedImportTable>,
        effective_tab: ImportCenterTab,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let locked_cnt = session.locked_files.len();
        let has_multi = session.tables.len() >= 2;
        let page = self.snapshot.import_inspect_page.as_ref();

        let col_badge = active_staged.map(|st| {
            let kept = st
                .columns
                .iter()
                .filter(|c| resolved_import_plan(st, c).map(|p| p.include).unwrap_or(true))
                .count();
            format!("{}/{}", kept, st.columns.len())
        });

        let tab_bar = div()
            .flex_shrink_0()
            .h(px(44.0))
            .px(px(14.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(active_staged.is_some(), |d| {
                        d.child(self.render_import_tab_btn(
                            "imp-tab-preview",
                            "数据预览",
                            IconName::Table2,
                            None,
                            ImportCenterTab::Preview,
                            effective_tab,
                            pal.accent,
                            pal,
                            ts,
                            cx,
                        ))
                        .child(self.render_import_tab_btn(
                            "imp-tab-columns",
                            "字段与清洗",
                            IconName::Columns3,
                            col_badge,
                            ImportCenterTab::Columns,
                            effective_tab,
                            pal.pulse,
                            pal,
                            ts,
                            cx,
                        ))
                    })
                    .when(has_multi, |d| {
                        d.child(self.render_import_tab_btn(
                            "imp-tab-merge",
                            "合并对齐矩阵",
                            IconName::Merge,
                            session.merge_into_single.then(|| "已启用".to_string()),
                            ImportCenterTab::MergeMatrix,
                            effective_tab,
                            pal.pulse,
                            pal,
                            ts,
                            cx,
                        ))
                    })
                    .when(locked_cnt > 0, |d| {
                        d.child(self.render_import_tab_btn(
                            "imp-tab-unlock",
                            "批量密码解锁台",
                            IconName::KeyRound,
                            Some(format!("{}", locked_cnt)),
                            ImportCenterTab::UnlockStudio,
                            effective_tab,
                            pal.amber_warn,
                            pal,
                            ts,
                            cx,
                        ))
                    }),
            )
            .when_some(active_staged, |d, st| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .max_w(px(280.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.5))
                                .py(px(1.5))
                                .rounded(px(5.0))
                                .bg(pal.surface_subtle)
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(st.encoding_note.clone()),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child(st.source_file_name.clone()),
                        ),
                )
            });

        let body = match effective_tab {
            ImportCenterTab::UnlockStudio => {
                self.render_import_unlock_studio_tab(session, pal, ts, cx)
            }
            ImportCenterTab::MergeMatrix => {
                self.render_import_merge_matrix_tab(session, pal, ts, cx)
            }
            ImportCenterTab::Columns => {
                if let Some(st) = active_staged {
                    self.render_import_columns_tab(st, page, pal, ts, cx)
                } else {
                    div().flex_1()
                }
            }
            ImportCenterTab::Preview => {
                if let Some(st) = active_staged {
                    self.render_import_preview_tab(st, page, pal, ts, cx)
                } else {
                    div().flex_1()
                }
            }
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(pal.canvas)
            .flex()
            .flex_col()
            .child(tab_bar)
            .child(body)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_import_tab_btn(
        &self,
        id: &'static str,
        label: &'static str,
        icon: IconName,
        badge: Option<String>,
        target: ImportCenterTab,
        active_tab: ImportCenterTab,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = active_tab == target;
        div()
            .id(id)
            .cursor_pointer()
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(if active {
                tint.opacity(if pal.is_dark { 0.18 } else { 0.11 })
            } else {
                Hsla::transparent_black()
            })
            .when(active, |d| d.border_1().border_color(tint.opacity(0.40)))
            .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
            .flex()
            .items_center()
            .gap(px(5.5))
            .on_click(cx.listener(move |this, _, win, cx| {
                this.commit_import_col_rename(win, cx);
                this.io.import_center_tab = target;
                cx.notify();
            }))
            .child(vec_icon(icon, 13.0, if active { tint } else { pal.ink_muted }))
            .child(
                div()
                    .text_size(ts.caption)
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { pal.ink_primary } else { pal.ink_secondary })
                    .child(label),
            )
            .when_some(badge, |d, b| {
                d.child(
                    div()
                        .px(px(5.5))
                        .py(px(0.5))
                        .rounded_full()
                        .bg(if active {
                            tint.opacity(0.22)
                        } else {
                            pal.surface_subtle
                        })
                        .font_features(tabular_nums())
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if active { tint } else { pal.ink_muted })
                        .child(b),
                )
            })
    }

    /// Zone 3：296px 右栏 — 独立滚动的策略与数据清洗检查器
    fn render_import_right_inspector(
        &self,
        session: &ImportSession,
        active_staged: Option<&StagedImportTable>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut cards = div()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0));

        // 卡片 1：入库目标（目标表名、Schema、冲突策略、存储形态）
        if let Some(st) = active_staged {
            let schema_display = if st.target_schema == "main" {
                "默认分区 (main)".to_string()
            } else {
                st.target_schema.clone()
            };
            let tid_mode = st.id.clone();
            let is_zero_copy = st.storage_mode == ImportStorageMode::ZeroCopyExternalView;

            let mut conflict_seg = div()
                .w_full()
                .p(px(2.5))
                .rounded(px(8.0))
                .bg(pal.surface_subtle)
                .border_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .gap(px(2.0));
            for (c_i, (policy, lbl)) in [
                (ImportConflictPolicy::AutoRename, "自动重命名"),
                (ImportConflictPolicy::Append, "追加写入"),
                (ImportConflictPolicy::Replace, "覆盖原表"),
            ]
            .into_iter()
            .enumerate()
            {
                let active = session.conflict_policy == policy;
                conflict_seg = conflict_seg.child(
                    div()
                        .id(SharedString::from(format!("imp-cp-{}", c_i)))
                        .cursor_pointer()
                        .flex_1()
                        .h(px(25.0))
                        .rounded(px(6.0))
                        .bg(if active {
                            pal.surface_elevated
                        } else {
                            Hsla::transparent_black()
                        })
                        .when(active, |d| d.border_1().border_color(pal.border_strong))
                        .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(ts.micro)
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { pal.ink_primary } else { pal.ink_muted })
                        .on_click(cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::SetImportOptions {
                                    conflict_policy: Some(policy),
                                    merge_into_single: None,
                                    merged_table_name: None,
                                    add_source_column: None,
                                },
                                "用户",
                                win,
                                cx,
                            );
                        }))
                        .child(lbl),
                );
            }

            let mut target_card = Self::inspector_card("入库目标", IconName::Database, pal.accent, pal, ts)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("目标表名"),
                        )
                        .child(
                            div()
                                .h(px(31.0))
                                .px(px(9.0))
                                .rounded(px(7.5))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .child(
                                    Input::new(&self.io.import_table_name_input)
                                        .appearance(false)
                                        .cleanable(false),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("归属分区（Schema）"),
                        )
                        .child(
                            div()
                                .id("imp-insp-schema-btn")
                                .cursor_pointer()
                                .h(px(31.0))
                                .px(px(10.0))
                                .rounded(px(7.5))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(if self.io.import_schema_popover_open {
                                    pal.accent
                                } else {
                                    pal.border
                                })
                                .hover(|s| s.bg(pal.surface_hover))
                                .flex()
                                .items_center()
                                .justify_between()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.io.import_schema_popover_open =
                                        !this.io.import_schema_popover_open;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_primary)
                                        .child(vec_icon(IconName::Layers, 12.0, pal.accent))
                                        .child(schema_display),
                                )
                                .child(vec_icon(IconName::ChevronDown, 12.0, pal.ink_muted)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("同名表冲突处理"),
                        )
                        .child(conflict_seg),
                );

            if st.supports_zero_copy_link {
                let tid_m1 = tid_mode.clone();
                let tid_m2 = tid_mode;
                target_card = target_card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("落库方式"),
                        )
                        .child(
                            div()
                                .w_full()
                                .p(px(2.5))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .id("imp-sm-phys")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(25.0))
                                        .rounded(px(6.0))
                                        .bg(if !is_zero_copy {
                                            pal.surface_elevated
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(ts.micro)
                                        .font_weight(if !is_zero_copy {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if !is_zero_copy {
                                            pal.ink_primary
                                        } else {
                                            pal.ink_muted
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            if is_zero_copy {
                                                this.apply_action(
                                                    WorkbenchAction::ToggleImportTableStorageMode {
                                                        id: tid_m1.clone(),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            }
                                        }))
                                        .child("实体入库"),
                                )
                                .child(
                                    div()
                                        .id("imp-sm-zc")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(25.0))
                                        .rounded(px(6.0))
                                        .bg(if is_zero_copy {
                                            pal.jade_soft
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(4.0))
                                        .text_size(ts.micro)
                                        .font_weight(if is_zero_copy {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if is_zero_copy {
                                            pal.jade_ok
                                        } else {
                                            pal.ink_muted
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            if !is_zero_copy {
                                                this.apply_action(
                                                    WorkbenchAction::ToggleImportTableStorageMode {
                                                        id: tid_m2.clone(),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            }
                                        }))
                                        .child(vec_icon(
                                            IconName::Link2,
                                            10.5,
                                            if is_zero_copy {
                                                pal.jade_ok
                                            } else {
                                                pal.ink_muted
                                            },
                                        ))
                                        .child("零拷贝外链"),
                                ),
                        ),
                );
            }

            cards = cards.child(target_card);

            // 卡片 2：表头与结构解析
            if st.supports_header_adjust || !st.smart_notes.is_empty() {
                let tid_dec = st.id.clone();
                let tid_inc = st.id.clone();
                let cur_hdr = st.header_row_idx;
                let mut parse_card = Self::inspector_card(
                    "结构与表头解析",
                    IconName::TableProperties,
                    pal.accent,
                    pal,
                    ts,
                );
                if st.supports_header_adjust {
                    parse_card = parse_card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_primary)
                                            .child("表头所在行"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_muted)
                                            .child("也可点击预览行号直设"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id("imp-hdr-minus")
                                            .cursor_pointer()
                                            .size(px(26.0))
                                            .rounded(px(6.0))
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                if cur_hdr > 0 {
                                                    this.apply_action(
                                                        WorkbenchAction::UpdateStagedImport {
                                                            id: tid_dec.clone(),
                                                            target_name: None,
                                                            target_schema: None,
                                                            selected: None,
                                                            header_row_idx: Some(cur_hdr - 1),
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(vec_icon(IconName::Minus, 11.0, pal.ink_secondary)),
                                    )
                                    .child(
                                        div()
                                            .w(px(44.0))
                                            .h(px(26.0))
                                            .px(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .flex()
                                            .items_center()
                                            .child(
                                                Input::new(&self.io.import_header_row_input)
                                                    .appearance(false)
                                                    .cleanable(false),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("imp-hdr-plus")
                                            .cursor_pointer()
                                            .size(px(26.0))
                                            .rounded(px(6.0))
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.apply_action(
                                                    WorkbenchAction::UpdateStagedImport {
                                                        id: tid_inc.clone(),
                                                        target_name: None,
                                                        target_schema: None,
                                                        selected: None,
                                                        header_row_idx: Some(cur_hdr + 1),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            }))
                                            .child(vec_icon(IconName::Plus, 11.0, pal.ink_secondary)),
                                    ),
                            ),
                    );
                }
                for note in st.smart_notes.iter().take(3) {
                    parse_card = parse_card.child(
                        div()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(pal.jade_soft)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(10.5))
                            .text_color(pal.jade_ok)
                            .child(vec_icon(IconName::Sparkles, 11.0, pal.jade_ok))
                            .child(note.clone()),
                    );
                }
                cards = cards.child(parse_card);
            }
        }

        // 卡片 3：多表合并组织策略（>= 2 表时呈现）
        if session.tables.len() >= 2 {
            let merge_on = session.merge_into_single;
            let add_src = session.add_source_column_on_merge;
            let mut merge_card = Self::inspector_card(
                "多表组织方式",
                IconName::Merge,
                pal.pulse,
                pal,
                ts,
            )
            .child(
                div()
                    .w_full()
                    .p(px(2.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("imp-org-sep")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(if !merge_on {
                                pal.surface_elevated
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.micro)
                            .font_weight(if !merge_on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if !merge_on { pal.ink_primary } else { pal.ink_muted })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SetImportOptions {
                                        conflict_policy: None,
                                        merge_into_single: Some(false),
                                        merged_table_name: None,
                                        add_source_column: None,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("分别建表"),
                    )
                    .child(
                        div()
                            .id("imp-org-merge")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(if merge_on {
                                pal.pulse
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.micro)
                            .font_weight(if merge_on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if merge_on { pal.on_vivid() } else { pal.ink_muted })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SetImportOptions {
                                        conflict_policy: None,
                                        merge_into_single: Some(true),
                                        merged_table_name: None,
                                        add_source_column: None,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("合并为一表"),
                    ),
            );

            if merge_on {
                merge_card = merge_card
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("合并后总表名"),
                            )
                            .child(
                                div()
                                    .h(px(30.0))
                                    .px(px(9.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .flex()
                                    .items_center()
                                    .child(
                                        Input::new(&self.io.import_merged_name_input)
                                            .appearance(false)
                                            .cleanable(false),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("imp-merge-add-src")
                            .cursor_pointer()
                            .py(px(3.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SetImportOptions {
                                        conflict_policy: None,
                                        merge_into_single: None,
                                        merged_table_name: None,
                                        add_source_column: Some(!add_src),
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .child("附带「来源表」血缘列"),
                            )
                            .child(Self::render_micro_switch(add_src, pal.pulse, pal)),
                    )
                    .child(
                        div()
                            .id("imp-open-matrix-btn")
                            .cursor_pointer()
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(pal.pulse_soft)
                            .border_1()
                            .border_color(pal.pulse_border)
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.pulse)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.io.import_center_tab = ImportCenterTab::MergeMatrix;
                                cx.notify();
                            }))
                            .child("核对多表列对齐矩阵")
                            .child(vec_icon(IconName::ArrowRight, 11.5, pal.pulse)),
                    );
            }
            cards = cards.child(merge_card);
        }

        // 卡片 4：入库清洗流水线（4 项向量化 DuckDB 单趟清洗开关）
        let clean = session.clean_options;
        let clean_card = Self::inspector_card(
            "入库清洗流水线",
            IconName::WandSparkles,
            pal.jade_ok,
            pal,
            ts,
        )
        .child(self.render_clean_toggle_row(
            "imp-cln-trim",
            "去除首尾空白",
            "清理 ASCII 与中文全角空格",
            clean.trim_whitespace,
            ImportCleanOptions {
                trim_whitespace: !clean.trim_whitespace,
                ..clean
            },
            pal,
            ts,
            cx,
        ))
        .child(self.render_clean_toggle_row(
            "imp-cln-empty",
            "剔除全空杂音行",
            "过滤选中列均为空的无效行",
            clean.drop_empty_rows,
            ImportCleanOptions {
                drop_empty_rows: !clean.drop_empty_rows,
                ..clean
            },
            pal,
            ts,
            cx,
        ))
        .child(self.render_clean_toggle_row(
            "imp-cln-null",
            "占位符规范为 NULL",
            "N/A · NULL · — · - · 无 · 暂无",
            clean.normalize_null_literals,
            ImportCleanOptions {
                normalize_null_literals: !clean.normalize_null_literals,
                ..clean
            },
            pal,
            ts,
            cx,
        ))
        .child(self.render_clean_toggle_row(
            "imp-cln-dedup",
            "按选中列全行去重",
            "入库阶段原生 DISTINCT 去重",
            clean.deduplicate_rows,
            ImportCleanOptions {
                deduplicate_rows: !clean.deduplicate_rows,
                ..clean
            },
            pal,
            ts,
            cx,
        ));

        cards = cards.child(clean_card);

        div()
            .w(px(296.0))
            .flex_shrink_0()
            .h_full()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("imp-right-inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(cards),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_clean_toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        on: bool,
        next_opts: ImportCleanOptions,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(8.0))
            .py(px(6.5))
            .rounded(px(7.5))
            .bg(if on {
                pal.jade_soft
            } else {
                pal.surface_subtle
            })
            .border_1()
            .border_color(if on {
                pal.jade_ok.opacity(0.35)
            } else {
                pal.hairline
            })
            .hover(|s| if on { s } else { s.bg(pal.surface_hover) })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .on_click(cx.listener(move |this, _, win, cx| {
                this.apply_action(
                    WorkbenchAction::SetImportCleanOptions(next_opts),
                    "用户",
                    win,
                    cx,
                );
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(pal.ink_muted)
                            .child(subtitle),
                    ),
            )
            .child(Self::render_micro_switch(on, pal.jade_ok, pal))
    }

    pub(crate) fn inspector_card(
        title: &'static str,
        icon: IconName,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .w_full()
            .p(px(11.0))
            .rounded(px(11.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(vec_icon(icon, 12.5, tint))
                    .child(
                        div()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(title),
                    ),
            )
    }

    /// 悬浮目标分区（Schema）选择器浮层（支持已有分区直选 + 一键新建分区）
    fn render_import_schema_popover(
        &self,
        session: &ImportSession,
        staged: &StagedImportTable,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut schemas: Vec<String> = vec!["main".to_string()];
        for sc in &self.snapshot.schemas {
            if !sc.is_external && !schemas.contains(&sc.name) {
                schemas.push(sc.name.clone());
            }
        }
        if !schemas.contains(&staged.target_schema) {
            schemas.push(staged.target_schema.clone());
        }
        let default_all = session.merge_into_single;

        let mut list = div().flex().flex_col().gap(px(3.0));
        for (i, sc) in schemas.into_iter().enumerate() {
            let active = staged.target_schema == sc;
            let disp = if sc == "main" {
                "默认分区 (main)".to_string()
            } else {
                sc.clone()
            };
            let sc_one = sc.clone();
            let sc_all = sc.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("imp-sc-opt-{}", i)))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(if active {
                        pal.accent_soft
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("imp-sc-pick-{}", i)))
                            .flex_1()
                            .cursor_pointer()
                            .text_size(ts.caption)
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pal.accent } else { pal.ink_primary })
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.io.import_schema_popover_open = false;
                                this.apply_import_target_schema(
                                    sc_one.clone(),
                                    default_all,
                                    win,
                                    cx,
                                );
                            }))
                            .child(disp),
                    )
                    .when(session.tables.len() > 1, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("imp-sc-all-{}", i)))
                                .cursor_pointer()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(pal.surface_subtle)
                                .hover(|s| s.bg(pal.accent_soft).text_color(pal.accent))
                                .text_size(px(10.0))
                                .text_color(pal.ink_muted)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.io.import_schema_popover_open = false;
                                    this.apply_import_target_schema(sc_all.clone(), true, win, cx);
                                }))
                                .child("全表应用"),
                        )
                    }),
            );
        }

        div()
            .id("imp-schema-pop-scrim")
            .absolute()
            .inset_0()
            .on_click(cx.listener(|this, _, _, cx| {
                this.io.import_schema_popover_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("imp-schema-pop-card")
                    .absolute()
                    .top(px(148.0))
                    .right(px(16.0))
                    .w(px(272.0))
                    .p(px(12.0))
                    .rounded(px(12.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("选择或新建目标分区"),
                            )
                            .child(
                                div()
                                    .id("imp-sc-close")
                                    .cursor_pointer()
                                    .size(px(20.0))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.io.import_schema_popover_open = false;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 11.5, pal.ink_muted)),
                            ),
                    )
                    .child(list)
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(29.0))
                                    .px(px(8.0))
                                    .rounded(px(7.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .child(
                                        Input::new(&self.io.import_new_schema_input)
                                            .appearance(false)
                                            .cleanable(false),
                                    ),
                            )
                            .child(
                                div()
                                    .id("imp-sc-create-apply")
                                    .cursor_pointer()
                                    .h(px(29.0))
                                    .px(px(9.0))
                                    .rounded(px(7.0))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let raw = this
                                            .io
                                            .import_new_schema_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_string();
                                        if !raw.is_empty() {
                                            this.io.import_schema_popover_open = false;
                                            this.apply_import_target_schema(
                                                raw,
                                                default_all,
                                                win,
                                                cx,
                                            );
                                            this.io.import_new_schema_input.update(
                                                cx,
                                                |s, cx| s.set_value("", win, cx),
                                            );
                                        }
                                    }))
                                    .child("新建"),
                            ),
                    ),
            )
    }

    /// 原生级微型拨动开关（28×16px，全站共享复用）
    pub(crate) fn render_micro_switch(on: bool, active_color: Hsla, pal: InkPalette) -> Div {
        div()
            .w(px(28.0))
            .h(px(16.0))
            .px(px(2.0))
            .rounded_full()
            .bg(if on { active_color } else { pal.border_strong })
            .flex()
            .items_center()
            .when(on, |d| d.justify_end())
            .when(!on, |d| d.justify_start())
            .child(div().size(px(12.0)).rounded_full().bg(pal.toggle_knob()))
    }
}
