use std::collections::HashSet;
use std::ops::Range;

use aurry_proto::{
    ImportSession, LockedImportFile, SensitivityLevel, SheetPage, StagedImportTable,
    WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ascii_pond::render_ambient_pond_entity;
use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::ROW_NUM_GUTTER_WIDTH;
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 导入预演空间极简顶栏（与全站偏好/库表顶栏完全对齐：返回药丸 / 库名 / 舞台名 + 精工添加与确认导入药丸）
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
        let is_multi = session.tables.len() > 1 || !session.locked_files.is_empty();
        let selected_count = session.tables.iter().filter(|t| t.selected).count();
        let total_selected_rows: u64 = session
            .tables
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.row_count)
            .sum();
        let is_merging = session.merge_into_single && selected_count >= 2;

        let (title_text, meta_text) = if !is_multi {
            if let Some(only) = session.tables.first() {
                (
                    "导入预览".to_string(),
                    format!(
                        "{} · {} · {} 列",
                        only.source_file_name,
                        format_cn_rows(only.row_count),
                        only.column_count
                    ),
                )
            } else {
                ("导入预览".to_string(), String::new())
            }
        } else {
            (
                "批量导入".to_string(),
                format!(
                    "已选 {} / {} 张表 · 共 {}",
                    selected_count,
                    session.tables.len(),
                    format_cn_rows(total_selected_rows)
                ),
            )
        };

        let commit_label = if is_merging {
            format!("合并导入 ({} 表)", selected_count)
        } else if selected_count > 1 {
            format!("导入 {} 张表", selected_count)
        } else {
            "确认导入".to_string()
        };

        let commit_bg = if is_merging { pal.pulse } else { pal.accent };
        let commit_fg = if is_merging {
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
            // 左段：统一面包屑风格（取消药丸 / 当前库 / 舞台名称 + 轻量化指标）
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.5))
                    .child(
                        div()
                            .id("imp-discard-left")
                            .cursor_pointer()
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
                            .tooltip(|window, cx| Tooltip::new("放弃本次导入 (ESC)").build(window, cx))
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
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child(db_title),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(vec_icon(IconName::ArrowDownToLine, 13.0, pal.accent))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(title_text),
                            )
                            .when(!meta_text.is_empty(), |el| {
                                el.child(
                                    div()
                                        .pl(px(3.0))
                                        .font_features(tabular_nums())
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(meta_text),
                                )
                            }),
                    ),
            )
            // 右段：纯图标继续添加药丸 + 主导入/合并导入药丸 + 隔离竖线 + 偏好药丸
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .id("imp-add-more-files")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(11.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| s.border_color(pal.accent_border).bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|window, cx| {
                                Tooltip::new("继续添加表格文件").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::Plus, 13.0, pal.ink_primary)),
                    )
                    .when(!cx.can_select_mixed_files_and_dirs(), |el| {
                        el.child(
                            div()
                                .id("imp-add-more-folders")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(11.0))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border_strong)
                                .hover(|s| {
                                    s.border_color(pal.accent_border).bg(pal.surface_hover)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|window, cx| {
                                    Tooltip::new("导入整个文件夹").build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.pick_and_import_folders(win, cx);
                                }))
                                .child(vec_icon(IconName::FolderOpen, 13.0, pal.ink_primary)),
                        )
                    })
                    .when(selected_count > 0, |el| {
                        el.child(
                            div()
                                .id("imp-commit-all-btn")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(15.0))
                                .rounded_full()
                                .bg(commit_bg)
                                .shadow(pal.hud_glow_shadow(false))
                                .hover(|s| s.opacity(0.9))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(commit_fg)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.commit_active_import_name_edit(win, cx);
                                    this.apply_action(
                                        WorkbenchAction::CommitImportSession,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("导入完成", cx);
                                }))
                                .child(vec_icon(commit_icon, 13.0, commit_fg))
                                .child(commit_label),
                        )
                    })
                    .child(div().w(px(1.0)).h(px(14.0)).bg(pal.border))
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
            .into_any_element()
    }

    /// 旗舰级悬浮卡片框架导入预演空间：与全站黑曜/钛白精密仪器美学 100% 统一
    pub(crate) fn render_import_staging_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(session) = self.snapshot.import_session.clone() else {
            return div()
                .size_full()
                .bg(pal.canvas)
                .flex()
                .items_center()
                .justify_center()
                .text_color(pal.ink_muted)
                .child("当前没有待导入的数据")
                .into_any_element();
        };

        let show_left_rail = session.tables.len() > 1 || !session.locked_files.is_empty();
        let active_staged = session
            .inspected_table_id
            .as_deref()
            .and_then(|id| session.tables.iter().find(|t| t.id == id))
            .or_else(|| session.tables.first());

        let right_pane: AnyElement = if let (Some(staged), Some(page)) =
            (active_staged, self.snapshot.import_inspect_page.clone())
        {
            self.render_import_live_sheet_pane(&session, staged, page, pal, ts, cx)
                .into_any_element()
        } else {
            self.render_locked_only_backdrop(&session, pal, ts, cx)
                .into_any_element()
        };

        let elevated_right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .shadow(pal.card_shadow())
            .overflow_hidden()
            .child(right_pane);

        if !show_left_rail {
            return div()
                .size_full()
                .bg(pal.canvas)
                .p(px(10.0))
                .flex()
                .child(elevated_right)
                .into_any_element();
        }

        let left_rail = self
            .render_import_master_rail(&session, active_staged.map(|t| t.id.as_str()), pal, ts, cx)
            .into_any_element();

        div()
            .size_full()
            .bg(pal.canvas)
            .p(px(10.0))
            .gap(px(10.0))
            .flex()
            .child(left_rail)
            .child(elevated_right)
            .into_any_element()
    }

    /// 左侧「待导入清单」与「多表合并蓝图」精密浮卡
    fn render_import_master_rail(
        &self,
        session: &ImportSession,
        active_id: Option<&str>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_count = session.tables.len();
        let selected_count = session.tables.iter().filter(|t| t.selected).count();
        let all_selected = total_count > 0 && selected_count == total_count;
        let merge_active = session.merge_into_single && selected_count >= 2;
        let add_src = session.add_source_column_on_merge;

        // 实时诊断选中多表的字段结构兼容性（零额外查询，毫秒级反馈）
        let (schema_exact_match, union_col_count, merged_total_rows) = if merge_active {
            let mut first_cols: Option<HashSet<&str>> = None;
            let mut exact = true;
            let mut union_set: HashSet<&str> = HashSet::new();
            let mut rows_sum: u64 = 0;
            for tbl in session.tables.iter().filter(|t| t.selected) {
                rows_sum += tbl.row_count;
                let cur_set: HashSet<&str> = tbl.columns.iter().map(|c| c.name.as_str()).collect();
                for &c in &cur_set {
                    union_set.insert(c);
                }
                match &first_cols {
                    None => first_cols = Some(cur_set),
                    Some(base) => {
                        if base != &cur_set {
                            exact = false;
                        }
                    }
                }
            }
            (exact, union_set.len(), rows_sum)
        } else {
            (true, 0, 0)
        };

        let locked_items: Vec<AnyElement> = session
            .locked_files
            .iter()
            .enumerate()
            .map(|(i, lf)| {
                self.render_compact_unlock_card(i, lf, pal, ts, cx)
                    .into_any_element()
            })
            .collect();

        let sheet_rows: Vec<AnyElement> = session
            .tables
            .iter()
            .enumerate()
            .map(|(i, tbl)| {
                let is_active = active_id == Some(tbl.id.as_str());
                let is_sel = tbl.selected;
                let id_toggle = tbl.id.clone();
                let id_pick = tbl.id.clone();
                let id_remove = tbl.id.clone();

                let source_subtitle = match &tbl.sheet_name {
                    Some(sn) => format!("{} · {}", tbl.source_file_name, sn),
                    None => tbl.source_file_name.clone(),
                };
                let (fmt_label, fmt_bg, fmt_fg) = Self::format_badge_style(&tbl.source_format, pal);
                let active_accent = if merge_active && is_sel {
                    pal.pulse
                } else {
                    pal.accent
                };
                let active_border = if merge_active && is_sel {
                    pal.pulse_border
                } else {
                    pal.accent_border
                };

                div()
                    .id(("imp-rail-row", i))
                    .group("imp-tile")
                    .cursor_pointer()
                    .relative()
                    .pl(px(12.0))
                    .pr(px(10.0))
                    .py(px(9.5))
                    .rounded(px(10.0))
                    .border_1()
                    .when(is_active, |d| {
                        d.bg(pal.surface_elevated)
                            .border_color(active_border)
                            .shadow(pal.card_shadow())
                    })
                    .when(!is_active, |d| {
                        d.bg(pal.surface_subtle)
                            .border_color(pal.hairline)
                            .hover(|s| {
                                s.bg(pal.surface_hover)
                                    .border_color(pal.border_strong)
                            })
                    })
                    .when(!is_sel, |d| d.opacity(0.48))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.commit_active_import_name_edit(win, cx);
                        this.apply_action(
                            WorkbenchAction::InspectStagedTable {
                                id: Some(id_pick.clone()),
                            },
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    // 左侧精工发光激活竖条
                    .when(is_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(0.0))
                                .top(px(8.0))
                                .bottom(px(8.0))
                                .w(px(3.0))
                                .rounded_full()
                                .bg(active_accent),
                        )
                    })
                    // 第一行：勾选圈 + 目标表名 + 格式色标 + 悬停移除键
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            // 精工圆形勾选指示点
                            .child(
                                div()
                                    .id(("imp-rail-chk", i))
                                    .cursor_pointer()
                                    .size(px(16.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .border_1()
                                    .when(is_sel, |d| {
                                        d.bg(active_accent).border_color(active_accent)
                                    })
                                    .when(!is_sel, |d| {
                                        d.bg(pal.surface)
                                            .border_color(pal.border_strong)
                                            .hover(|s| s.border_color(pal.accent))
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        cx.stop_propagation();
                                        this.apply_action(
                                            WorkbenchAction::UpdateStagedImport {
                                                id: id_toggle.clone(),
                                                target_name: None,
                                                target_schema: None,
                                                selected: Some(!is_sel),
                                                header_row_idx: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .when(is_sel, |d| {
                                        d.child(vec_icon(
                                            IconName::Check,
                                            10.0,
                                            if merge_active {
                                                pal.on_vivid()
                                            } else {
                                                pal.accent_fg
                                            },
                                        ))
                                    }),
                            )
                            // 目标表名
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(ts.caption)
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(pal.ink_primary)
                                    .child(tbl.target_table_name.clone()),
                            )
                            // 彩色格式微章
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.5))
                                    .py(px(1.5))
                                    .rounded(px(4.5))
                                    .bg(fmt_bg)
                                    .font_family(mono_font_family())
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fmt_fg)
                                    .child(fmt_label),
                            )
                            // 悬停渐显移除键
                            .child(
                                div()
                                    .id(("imp-rail-del", i))
                                    .cursor_pointer()
                                    .size(px(18.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .opacity(0.0)
                                    .group_hover("imp-tile", |s| s.opacity(1.0))
                                    .hover(|s| s.bg(pal.cinnabar_soft))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("移出待导入清单").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        cx.stop_propagation();
                                        this.apply_action(
                                            WorkbenchAction::RemoveStagedImport {
                                                id: id_remove.clone(),
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                            ),
                    )
                    // 第二行：来源文件/工作表 + 行列体量与涉密/护航微标
                    .child(
                        div()
                            .w_full()
                            .pl(px(24.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_muted)
                                    .child(source_subtitle),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when(tbl.has_secret_columns, |d| {
                                        d.child(vec_icon(
                                            IconName::LockKeyhole,
                                            10.0,
                                            pal.amber_warn,
                                        ))
                                    })
                                    .when(!tbl.smart_notes.is_empty(), |d| {
                                        d.child(vec_icon(IconName::Sparkles, 10.0, pal.jade_ok))
                                    })
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child(format!(
                                                "{} · {}列",
                                                format_cn_rows(tbl.row_count).replace(" 行", "行"),
                                                tbl.column_count
                                            )),
                                    ),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .w(px(320.0))
            .h_full()
            .flex_shrink_0()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .shadow(pal.card_shadow())
            .overflow_hidden()
            .flex()
            .flex_col()
            // 1. 清单顶带（与右侧 48px 控制带严格水平对齐）
            .child(
                div()
                    .h(px(48.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .size(px(24.0))
                                    .rounded(px(6.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::Layers, 12.5, pal.accent)),
                            )
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("待导入清单"),
                            )
                            .child(
                                div()
                                    .px(px(6.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.surface_subtle)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .child(format!("{}/{}", selected_count, total_count)),
                            ),
                    )
                    .when(total_count > 0, |el| {
                        el.child(
                            div()
                                .id("imp-rail-toggle-all")
                                .cursor_pointer()
                                .px(px(8.5))
                                .py(px(3.5))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .hover(|s| {
                                    s.border_color(pal.accent_border)
                                        .text_color(pal.ink_primary)
                                })
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_muted)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::ToggleAllStagedImports {
                                            selected: !all_selected,
                                        },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }))
                                .child(if all_selected { "清空" } else { "全选" }),
                        )
                    }),
            )
            // 2. 独立大气入库模式区：双态分段药丸（分别建表 | 合并为一张表）+ 展开式合并蓝图卡
            .when(total_count >= 2, |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(11.0))
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        // 双态分段切换器
                        .child(
                            div()
                                .w_full()
                                .p(px(3.0))
                                .rounded(px(9.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                // 模式一：分别建表
                                .child(
                                    div()
                                        .id("imp-mode-separate")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(28.0))
                                        .rounded(px(6.5))
                                        .border_1()
                                        .when(!merge_active, |d| {
                                            d.bg(pal.surface)
                                                .border_color(pal.accent_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(merge_active, |d| {
                                            d.border_color(gpui_kit::transparent_black())
                                                .text_color(pal.ink_muted)
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .text_color(pal.ink_primary)
                                                })
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.5))
                                        .text_size(ts.micro)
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
                                        .child(vec_icon(
                                            IconName::LayoutGrid,
                                            12.0,
                                            if !merge_active {
                                                pal.accent
                                            } else {
                                                pal.ink_muted
                                            },
                                        ))
                                        .child("分别建表"),
                                )
                                // 模式二：合并为一张表
                                .child(
                                    div()
                                        .id("imp-mode-merge")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(28.0))
                                        .rounded(px(6.5))
                                        .border_1()
                                        .when(merge_active, |d| {
                                            d.bg(pal.pulse_soft)
                                                .border_color(pal.pulse_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.pulse)
                                        })
                                        .when(!merge_active, |d| {
                                            d.border_color(gpui_kit::transparent_black())
                                                .text_color(if selected_count >= 2 {
                                                    pal.ink_muted
                                                } else {
                                                    pal.ink_faint
                                                })
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .text_color(pal.ink_primary)
                                                })
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.5))
                                        .text_size(ts.micro)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            if selected_count < 2 {
                                                this.show_ephemeral_toast(
                                                    "请先勾选至少 2 张待导入表",
                                                    cx,
                                                );
                                                return;
                                            }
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
                                        .child(vec_icon(
                                            IconName::Merge,
                                            12.0,
                                            if merge_active {
                                                pal.pulse
                                            } else {
                                                pal.ink_muted
                                            },
                                        ))
                                        .child("合并为一张表"),
                                ),
                        )
                        // 合并蓝图精工配置卡（仅在激活合并模式时呈现）
                        .when(merge_active, |d| {
                            let compat_label = if schema_exact_match {
                                format!("字段完全一致 · {} 列", union_col_count)
                            } else {
                                format!("按列名对齐 · 并集 {} 列", union_col_count)
                            };
                            d.child(
                                div()
                                    .p(px(11.0))
                                    .rounded(px(10.0))
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .flex()
                                    .flex_col()
                                    .gap(px(9.0))
                                    // 结构兼容实时诊断 + 合并后总行数
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(2.5))
                                                    .rounded_full()
                                                    .bg(if schema_exact_match {
                                                        pal.jade_soft
                                                    } else {
                                                        pal.surface
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.5))
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if schema_exact_match {
                                                        pal.jade_ok
                                                    } else {
                                                        pal.pulse
                                                    })
                                                    .child(vec_icon(
                                                        if schema_exact_match {
                                                            IconName::Check
                                                        } else {
                                                            IconName::Sparkles
                                                        },
                                                        10.5,
                                                        if schema_exact_match {
                                                            pal.jade_ok
                                                        } else {
                                                            pal.pulse
                                                        },
                                                    ))
                                                    .child(compat_label),
                                            )
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_secondary)
                                                    .child(format!(
                                                        "共 {}",
                                                        format_cn_rows(merged_total_rows)
                                                    )),
                                            ),
                                    )
                                    // 合并总表名输入框
                                    .child(
                                        div()
                                            .h(px(30.0))
                                            .px(px(9.0))
                                            .rounded(px(7.5))
                                            .bg(pal.surface)
                                            .border_1()
                                            .border_color(pal.pulse_border)
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(vec_icon(IconName::Table2, 12.5, pal.pulse))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(
                                                        Input::new(&self.io.import_merged_name_input)
                                                            .appearance(false),
                                                    ),
                                            ),
                                    )
                                    // 附带来源表追溯列微开关
                                    .child(
                                        div()
                                            .id("imp-rail-src-col")
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .hover(|s| s.text_color(pal.ink_primary))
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
                                            .child("附带「来源表」追溯列")
                                            .child(Self::render_micro_switch(
                                                add_src,
                                                pal.pulse,
                                                pal,
                                            )),
                                    ),
                            )
                        }),
                )
            })
            // 3. 可滚动队列卡片区（底部预留 108px 缓冲，完整避让常驻悬浮指令舱）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(10.0))
                    .pb(px(108.0))
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .when(!locked_items.is_empty(), |el| {
                        let locked_total = session.locked_files.len();
                        let remember = self.io.import_remember_password;
                        el.child(
                            div()
                                .pb(px(4.0))
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                // 统一批量多口令矩阵解锁舱（一次将所有候选密码全量尝试全部待解锁文件）
                                .child(
                                    div()
                                        .p(px(11.0))
                                        .rounded(px(10.0))
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn.opacity(0.75))
                                        .flex()
                                        .flex_col()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(vec_icon(
                                                            IconName::LockKeyhole,
                                                            13.0,
                                                            pal.amber_warn,
                                                        ))
                                                        .child(
                                                            div()
                                                                .text_size(ts.micro)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.ink_primary)
                                                                .child(format!(
                                                                    "批量多口令解锁（{} 个加密文件）",
                                                                    locked_total
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .h(px(30.0))
                                                .px(px(8.5))
                                                .rounded(px(7.0))
                                                .bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.border_strong)
                                                .flex()
                                                .items_center()
                                                .text_color(pal.ink_primary)
                                                .child(
                                                    Input::new(&self.io.import_password_input)
                                                        .appearance(false),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_muted)
                                                .child("支持一次填入多个密码（空格 / 逗号 / 分号分隔），将自动连同密码本对全部加密文件矩阵试探"),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .id("rail-batch-rem-pwd")
                                                        .cursor_pointer()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(5.5))
                                                        .text_size(px(10.5))
                                                        .text_color(pal.ink_secondary)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.io.import_remember_password =
                                                                !this.io.import_remember_password;
                                                            cx.notify();
                                                        }))
                                                        .child(Self::render_micro_switch(
                                                            remember,
                                                            pal.amber_warn,
                                                            pal,
                                                        ))
                                                        .child("记住命中口令"),
                                                )
                                                .child(
                                                    div()
                                                        .id("rail-batch-unlock-go")
                                                        .cursor_pointer()
                                                        .h(px(25.0))
                                                        .px(px(12.0))
                                                        .rounded_full()
                                                        .bg(pal.amber_warn)
                                                        .hover(|s| s.opacity(0.9))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.on_amber())
                                                        .on_click(cx.listener(|this, _, win, cx| {
                                                            let raw = this
                                                                .io
                                                                .import_password_input
                                                                .read(cx)
                                                                .value()
                                                                .to_string();
                                                            let rem =
                                                                this.io.import_remember_password;
                                                            this.apply_action(
                                                                WorkbenchAction::UnlockAllLockedImportFiles {
                                                                    passwords: vec![raw],
                                                                    remember_in_vault: rem,
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                            this.io
                                                                .import_password_input
                                                                .update(cx, |s, cx| {
                                                                    s.set_value("", win, cx)
                                                                });
                                                        }))
                                                        .child(format!(
                                                            "批量解锁全部 ({})",
                                                            locked_total
                                                        )),
                                                ),
                                        ),
                                )
                                .children(locked_items),
                        )
                    })
                    .children(sheet_rows),
            )
    }

    fn format_badge_style(source_format: &str, pal: InkPalette) -> (&'static str, Hsla, Hsla) {
        let upper = source_format.to_ascii_uppercase();
        if upper.contains("WPS") || upper.contains(".ET") {
            ("WPS", pal.jade_soft, pal.jade_ok)
        } else if upper.contains("XLSX") || upper.contains("EXCEL") {
            ("XLSX", pal.jade_soft, pal.jade_ok)
        } else if upper.contains("XLS") {
            ("XLS", pal.jade_soft, pal.jade_ok)
        } else if upper.contains("PARQUET") {
            ("PQ", pal.pulse_soft, pal.pulse)
        } else if upper.contains("JSON") {
            ("JSON", pal.amber_soft, pal.amber_warn)
        } else if upper.contains("TSV") || source_format.contains("剪贴") {
            ("TSV", pal.accent_soft, pal.accent)
        } else {
            ("CSV", pal.accent_soft, pal.accent)
        }
    }

    fn render_compact_unlock_card(
        &self,
        idx: usize,
        lf: &LockedImportFile,
        pal: InkPalette,
        ts: TypeScale,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(("imp-rail-locked", idx))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.amber_warn.opacity(0.42))
            .flex()
            .flex_col()
            .gap(px(3.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.5))
                    .child(vec_icon(IconName::LockKeyhole, 12.0, pal.amber_warn))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(lf.file_name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(5.5))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(pal.amber_soft)
                            .text_size(px(9.0))
                            .text_color(pal.amber_warn)
                            .child("待解锁"),
                    ),
            )
            .when_some(lf.last_error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(pal.cinnabar_danger)
                        .child(err),
                )
            })
    }

    fn render_locked_only_backdrop(
        &self,
        session: &ImportSession,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pond_on = self.snapshot.settings.ambient_pond_enabled;
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.35,
                    cx,
                ))
            })
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(vec_icon(IconName::LockKeyhole, 24.0, pal.amber_warn))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(format!(
                                "请在左侧输入口令解锁 {} 个加密表格",
                                session.locked_files.len()
                            )),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child("解密全程在内存中进行，不在磁盘留存明文副本"),
                    ),
            )
    }

    /// 右侧精工预览台：48px 精密控制带（支持表头行号直接输入数字 + 步进、分区切换、重名策略）+ 满屏虚拟网格
    fn render_import_live_sheet_pane(
        &self,
        session: &ImportSession,
        staged: &StagedImportTable,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let staged_id_dec = staged.id.clone();
        let staged_id_inc = staged.id.clone();
        let cur_hdr = staged.header_row_idx;
        let next_policy = session.conflict_policy.cycle_next();
        let cur_policy_label = session.conflict_policy.label_cn();
        let notes_tip: Option<SharedString> = if staged.smart_notes.is_empty() {
            None
        } else {
            Some(staged.smart_notes.join(" · ").into())
        };

        let cur_schema_label = if staged.target_schema == "main" || staged.target_schema.trim().is_empty() {
            "默认分区".to_string()
        } else {
            staged.target_schema.clone()
        };
        let is_new_schema = staged.target_schema != "main"
            && !self
                .snapshot
                .schemas
                .iter()
                .any(|s| !s.is_external && s.name == staged.target_schema);
        let schema_pop_open = self.io.import_schema_popover_open;

        let selected_count = session.tables.iter().filter(|t| t.selected).count();
        let merge_active = session.merge_into_single && selected_count >= 2 && staged.selected;

        let cols = page.columns.clone();
        let rows = page.rows.clone();
        let row_count = rows.len();
        let total_rows = page.total_rows;

        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut max_w = visual_char_width(&c.name) + 6;
                for r in rows.iter().take(32) {
                    if let Some(Some(v)) = r.get(i) {
                        max_w = max_w.max(visual_char_width(v));
                    }
                }
                ((max_w as f32) * 7.6 + 52.0).clamp(124.0, 320.0)
            })
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();
        let sb_size = Scrollbar::width();

        let h_handle_for_rows = self.io.import_inspect_h_scroll_handle.clone();
        let cols_for_rows = cols.clone();
        let widths_for_rows = col_px_widths.clone();
        let row_hover_tint = pal.grid().row_hover;
        let cell_hover_tint = pal.grid().cell_hover;

        div()
            .size_full()
            .relative()
            .bg(pal.surface)
            .flex()
            .flex_col()
            // 48px 精密控制带（与左侧待导入清单顶带严格同高对齐）
            .child(
                div()
                    .h(px(48.0))
                    .w_full()
                    .px(px(14.0))
                    .bg(pal.surface)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    // 左端：图标井 + 目标表名编辑框 + 分区切换 + 编码与智能护航指示
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.5))
                            .child(
                                div()
                                    .size(px(26.0))
                                    .flex_shrink_0()
                                    .rounded(px(7.0))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::Table2, 13.0, pal.accent)),
                            )
                            .child(
                                div()
                                    .w(px(228.0))
                                    .h(px(28.0))
                                    .px(px(9.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child("表名"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(
                                                Input::new(&self.io.import_table_name_input)
                                                    .appearance(false),
                                            ),
                                    ),
                            )
                            // 目标分区选择与新建胶囊（始终可用，支持选择已有分区或输入任意新分区名称）
                            .child(
                                div()
                                    .id("imp-schema-popover-trigger")
                                    .cursor_pointer()
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded_full()
                                    .border_1()
                                    .when(schema_pop_open || is_new_schema, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_color(pal.accent_border)
                                            .text_color(pal.accent)
                                    })
                                    .when(!schema_pop_open && !is_new_schema, |d| {
                                        d.bg(pal.surface_subtle)
                                            .border_color(pal.border_strong)
                                            .text_color(pal.ink_secondary)
                                            .hover(|s| {
                                                s.border_color(pal.accent_border)
                                                    .text_color(pal.ink_primary)
                                            })
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .tooltip(|window, cx| {
                                        Tooltip::new("选择已有分区或新建目标分区").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.io.import_schema_popover_open =
                                            !this.io.import_schema_popover_open;
                                        if this.io.import_schema_popover_open {
                                            this.io.import_new_schema_input
                                                .update(cx, |s, cx| s.focus(win, cx));
                                        }
                                        cx.notify();
                                    }))
                                    .child(vec_icon(
                                        IconName::FolderOpen,
                                        11.5,
                                        if schema_pop_open || is_new_schema {
                                            pal.accent
                                        } else {
                                            pal.ink_muted
                                        },
                                    ))
                                    .child(cur_schema_label)
                                    .when(is_new_schema, |d| {
                                        d.child(
                                            div()
                                                .px(px(4.5))
                                                .py(px(0.5))
                                                .rounded(px(4.0))
                                                .bg(pal.accent)
                                                .text_size(px(8.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_fg)
                                                .child("新建"),
                                        )
                                    })
                                    .child(vec_icon(
                                        IconName::ChevronDown,
                                        10.5,
                                        if schema_pop_open || is_new_schema {
                                            pal.accent
                                        } else {
                                            pal.ink_faint
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_muted)
                                    .child(staged.encoding_note.clone()),
                            )
                            .when_some(notes_tip, |el, tip| {
                                el.child(
                                    div()
                                        .id("imp-smart-tip")
                                        .size(px(22.0))
                                        .rounded_full()
                                        .bg(pal.jade_soft)
                                        .border_1()
                                        .border_color(pal.jade_ok.opacity(0.4))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                        .child(vec_icon(IconName::Sparkles, 11.0, pal.jade_ok)),
                                )
                            })
                            .when(staged.has_secret_columns, |el| {
                                el.child(
                                    div()
                                        .id("imp-secret-tip")
                                        .size(px(22.0))
                                        .rounded_full()
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn.opacity(0.45))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(|window, cx| {
                                            Tooltip::new("已自动识别涉密列，入库后纳入涉密脱敏护栏")
                                                .build(window, cx)
                                        })
                                        .child(vec_icon(
                                            IconName::LockKeyhole,
                                            10.5,
                                            pal.amber_warn,
                                        )),
                                )
                            }),
                    )
                    // 右端：表头行直输+步进精工胶囊 + 重名策略循环药丸
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(staged.supports_header_adjust, |el| {
                                el.child(
                                    div()
                                        .id("imp-hdr-capsule")
                                        .h(px(28.0))
                                        .pl(px(10.0))
                                        .pr(px(3.5))
                                        .rounded_full()
                                        .bg(pal.surface_subtle)
                                        .border_1()
                                        .border_color(pal.border_strong)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.5))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("指定表头所在行号（可直接输入数字回车或点击增减）")
                                                .build(window, cx)
                                        })
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_muted)
                                                .child("表头行"),
                                        )
                                        .child(
                                            div()
                                                .id("insp-hdr-dec")
                                                .cursor_pointer()
                                                .size(px(20.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    if cur_hdr > 0 {
                                                        this.commit_active_import_name_edit(
                                                            win, cx,
                                                        );
                                                        this.apply_action(
                                                            WorkbenchAction::UpdateStagedImport {
                                                                id: staged_id_dec.clone(),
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
                                                .child(vec_icon(
                                                    IconName::Minus,
                                                    10.5,
                                                    if cur_hdr > 0 {
                                                        pal.ink_primary
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                )),
                                        )
                                        // 直接数字输入框
                                        .child(
                                            div()
                                                .w(px(40.0))
                                                .h(px(20.0))
                                                .px(px(5.0))
                                                .rounded(px(5.5))
                                                .bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.border)
                                                .flex()
                                                .items_center()
                                                .font_family(mono_font_family())
                                                .font_features(tabular_nums())
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.ink_primary)
                                                .child(
                                                    Input::new(&self.io.import_header_row_input)
                                                        .appearance(false),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("insp-hdr-inc")
                                                .cursor_pointer()
                                                .size(px(20.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.commit_active_import_name_edit(win, cx);
                                                    this.apply_action(
                                                        WorkbenchAction::UpdateStagedImport {
                                                            id: staged_id_inc.clone(),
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
                                                .child(vec_icon(
                                                    IconName::Plus,
                                                    10.5,
                                                    pal.ink_primary,
                                                )),
                                        ),
                                )
                            })
                            // Phase 2：外部 Parquet / 大 CSV / JSON 支持「实体入库 ⇄ 零拷贝外链」一键切换
                            .when(staged.supports_zero_copy_link, |el| {
                                let is_link = staged.storage_mode
                                    == aurry_proto::ImportStorageMode::ZeroCopyExternalView;
                                let toggle_id = staged.id.clone();
                                el.child(
                                    div()
                                        .id("imp-storage-mode-toggle-pill")
                                        .cursor_pointer()
                                        .h(px(28.0))
                                        .px(px(11.0))
                                        .rounded_full()
                                        .bg(if is_link {
                                            pal.jade_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .border_color(if is_link {
                                            pal.jade_ok.opacity(0.45)
                                        } else {
                                            pal.border_strong
                                        })
                                        .hover(|s| {
                                            s.border_color(pal.jade_ok)
                                                .bg(if is_link {
                                                    pal.jade_soft
                                                } else {
                                                    pal.surface_hover
                                                })
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(if is_link {
                                                "当前：零拷贝外链视图（0 字节库膨胀，直读原磁盘文件；点击切回实体入库）"
                                            } else {
                                                "当前：实体入库为物理表（点击切换为 0 字节零拷贝外链视图）"
                                            })
                                            .build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.commit_active_import_name_edit(win, cx);
                                            this.apply_action(
                                                WorkbenchAction::ToggleImportTableStorageMode {
                                                    id: toggle_id.clone(),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(
                                            if is_link {
                                                IconName::Link2
                                            } else {
                                                IconName::Database
                                            },
                                            11.5,
                                            if is_link {
                                                pal.jade_ok
                                            } else {
                                                pal.ink_secondary
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if is_link {
                                                    pal.jade_ok
                                                } else {
                                                    pal.ink_primary
                                                })
                                                .child(staged.storage_mode.label_cn()),
                                        ),
                                )
                            })
                            // 同名策略循环药丸
                            .child(
                                div()
                                    .id("imp-policy-cycle-pill")
                                    .cursor_pointer()
                                    .h(px(28.0))
                                    .px(px(11.0))
                                    .rounded_full()
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border)
                                            .bg(pal.surface_hover)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(10.5))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("重名表处理策略（点击循环切换）")
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::SetImportOptions {
                                                conflict_policy: Some(next_policy),
                                                merge_into_single: None,
                                                merged_table_name: None,
                                                add_source_column: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(div().text_color(pal.ink_muted).child("重名"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(cur_policy_label),
                                    ),
                            ),
                    ),
            )
            // 全屏 120 FPS 虚拟预览网格主体
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                        let delta = ev.delta.pixel_delta(ts.row_height);
                        if delta.x.abs() > px(0.5) {
                            let cur = this.io.import_inspect_h_scroll_handle.offset();
                            let max_x = this.io.import_inspect_h_scroll_handle.max_offset().x;
                            let next_x = (cur.x + delta.x).clamp(-max_x, px(0.0));
                            if (next_x - cur.x).abs() > px(0.1) {
                                this.io.import_inspect_h_scroll_handle
                                    .set_offset(point(next_x, px(0.0)));
                                cx.notify();
                            }
                        }
                    }))
                    // 置顶表头
                    .child(
                        div()
                            .h(ts.header_height)
                            .w_full()
                            .pr(sb_size)
                            .flex_shrink_0()
                            .bg(pal.surface_subtle)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .child(
                                div()
                                    .w(px(ROW_NUM_GUTTER_WIDTH))
                                    .h_full()
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .border_r_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .font_family(mono_font_family())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child("#"),
                            )
                            .child(
                                div()
                                    .id("imp-inspect-head-hscroll")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_x_scroll()
                                    .track_scroll(&self.io.import_inspect_h_scroll_handle)
                                    .child(
                                        div()
                                            .w(px(cols_total_w))
                                            .h_full()
                                            .flex()
                                            .children(cols.iter().enumerate().map(|(i, col)| {
                                                let is_secret =
                                                    col.sensitivity == SensitivityLevel::Secret;
                                                div()
                                                    .w(px(col_px_widths[i]))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .px(px(10.0))
                                                    .border_r_1()
                                                    .border_color(pal.border)
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(5.0))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(5.0))
                                                            .child(
                                                                div()
                                                                    .overflow_hidden()
                                                                    .text_size(ts.caption)
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(pal.ink_primary)
                                                                    .child(col.name.clone()),
                                                            )
                                                            .when(is_secret, |d| {
                                                                d.child(vec_icon(
                                                                    IconName::LockKeyhole,
                                                                    10.0,
                                                                    pal.amber_warn,
                                                                ))
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(px(9.5))
                                                            .text_color(pal.ink_faint)
                                                            .child(col.short_type_badge()),
                                                    )
                                            })),
                                    ),
                            ),
                    )
                    // 虚拟行数据体
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .pr(sb_size)
                            .pb(sb_size)
                            .child(
                                uniform_list(
                                    "imp-inspect-virtual-rows",
                                    row_count + 4,
                                    move |range: Range<usize>, _win, _cx| {
                                        let sx = h_handle_for_rows.offset().x;
                                        range
                                            .map(|r_idx| {
                                                if r_idx >= row_count {
                                                    return div().h(ts.row_height).w_full();
                                                }
                                                let rdata = &rows[r_idx];
                                                let zebra_bg = if r_idx % 2 == 1 {
                                                    pal.grid().zebra
                                                } else {
                                                    pal.surface
                                                };
                                                div()
                                                    .group("irow")
                                                    .h(ts.row_height)
                                                    .w_full()
                                                    .bg(zebra_bg)
                                                    .border_b_1()
                                                    .border_color(pal.hairline)
                                                    .hover(move |s| s.bg(row_hover_tint))
                                                    .flex()
                                                    .child(
                                                        div()
                                                            .w(px(ROW_NUM_GUTTER_WIDTH))
                                                            .h_full()
                                                            .flex_shrink_0()
                                                            .px(px(10.0))
                                                            .bg(pal.surface_subtle)
                                                            .border_r_1()
                                                            .border_color(pal.border)
                                                            .group_hover("irow", move |s| {
                                                                s.bg(pal.accent_soft)
                                                                    .text_color(pal.accent)
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .justify_end()
                                                            .font_family(mono_font_family())
                                                            .font_features(tabular_nums())
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_faint)
                                                            .child((r_idx + 1).to_string()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .h_full()
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .ml(sx)
                                                                    .w(px(cols_total_w))
                                                                    .h_full()
                                                                    .flex()
                                                                    .children(
                                                                        cols_for_rows
                                                                            .iter()
                                                                            .enumerate()
                                                                            .map(|(ci, col)| {
                                                                                let val = rdata
                                                                                    .get(ci)
                                                                                    .cloned()
                                                                                    .flatten();
                                                                                div()
                                                                                    .w(px(
                                                                                        widths_for_rows
                                                                                            [ci],
                                                                                    ))
                                                                                    .h_full()
                                                                                    .flex_shrink_0()
                                                                                    .px(px(10.0))
                                                                                    .border_r_1()
                                                                                    .border_color(
                                                                                        pal.hairline,
                                                                                    )
                                                                                    .hover(move |s| {
                                                                                        s.bg(
                                                                                            cell_hover_tint,
                                                                                        )
                                                                                        .border_1()
                                                                                        .border_color(
                                                                                            pal.accent_border,
                                                                                        )
                                                                                    })
                                                                                    .overflow_hidden()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .when(
                                                                                        col.is_numeric,
                                                                                        |d| {
                                                                                            d.justify_end()
                                                                                                .font_features(
                                                                                                    tabular_nums(),
                                                                                                )
                                                                                        },
                                                                                    )
                                                                                    .child(
                                                                                        if let Some(
                                                                                            v,
                                                                                        ) = val
                                                                                        {
                                                                                            div()
                                                                                                .overflow_hidden()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.ink_primary)
                                                                                                .child(v)
                                                                                                .into_any_element()
                                                                                        } else {
                                                                                            div()
                                                                                                .text_size(ts.micro)
                                                                                                .text_color(pal.ink_faint)
                                                                                                .child("空")
                                                                                                .into_any_element()
                                                                                        },
                                                                                    )
                                                                            }),
                                                                    ),
                                                            ),
                                                    )
                                            })
                                            .collect()
                                    },
                                )
                                .track_scroll(&self.io.import_inspect_scroll_handle)
                                .size_full(),
                            ),
                    )
                    // 右上角表头衔接块 + 垂直滚动条
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .w(sb_size)
                            .h(ts.header_height - px(1.0))
                            .bg(pal.surface_subtle)
                            .border_l_1()
                            .border_color(pal.hairline),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(ts.header_height)
                            .right_0()
                            .bottom(sb_size)
                            .w(sb_size)
                            .bg(pal.surface_subtle)
                            .border_l_1()
                            .border_color(pal.hairline)
                            .child(
                                Scrollbar::vertical(&self.io.import_inspect_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    // 水平滚动条
                    .child(
                        div()
                            .absolute()
                            .left(px(ROW_NUM_GUTTER_WIDTH))
                            .right(sb_size)
                            .bottom_0()
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .child(
                                Scrollbar::horizontal(&self.io.import_inspect_h_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    // 左下角（# 行号列下端）与右下角（双滚动条交汇处）精密收口
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .w(px(ROW_NUM_GUTTER_WIDTH))
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(1.0))
                                    .bg(pal.border),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .w(sb_size)
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_l_1()
                            .border_color(pal.hairline),
                    ),
            )
            // 极简底栏（带合并去向提示）
            .child(
                div()
                    .h(px(28.0))
                    .w_full()
                    .px(px(14.0))
                    .bg(pal.surface_subtle)
                    .border_t_1()
                    .border_color(pal.border)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(10.5))
                    .text_color(pal.ink_muted)
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .child(if staged.skipped_banner_rows > 0 {
                                format!(
                                    "预览中 · 共 {} · {} 列 · 已跳过前 {} 行说明区",
                                    format_cn_rows(total_rows),
                                    cols.len(),
                                    staged.skipped_banner_rows
                                )
                            } else {
                                format!(
                                    "预览中 · 共 {} · {} 列",
                                    format_cn_rows(total_rows),
                                    cols.len()
                                )
                            }),
                    )
                    .child(if merge_active {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_color(pal.pulse)
                            .font_weight(FontWeight::MEDIUM)
                            .child(vec_icon(IconName::Merge, 11.0, pal.pulse))
                            .child(format!("将合并入「{}」", session.merged_table_name))
                            .into_any_element()
                    } else {
                        div()
                            .text_color(pal.ink_faint)
                            .child("暂存预演 · 尚未写入正式库")
                            .into_any_element()
                    }),
            )
            .when(self.io.import_schema_popover_open, |el| {
                el.child(self.render_import_schema_popover(session, staged, pal, ts, cx))
            })
    }

    /// 目标分区选择与即时新建浮窗（支持已有分区快选 + 输入任意新分区名，可应用于当前表或全部表）
    fn render_import_schema_popover(
        &self,
        session: &ImportSession,
        staged: &StagedImportTable,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut choices: Vec<(String, bool)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // 1. 始终包含默认分区 main
        seen.insert("main".to_string());
        choices.push(("main".to_string(), false));

        // 2. 当前库内所有已有可写分区
        for sc in &self.snapshot.schemas {
            if !sc.is_external && seen.insert(sc.name.clone()) {
                choices.push((sc.name.clone(), false));
            }
        }

        // 3. 当前导入会话中用户刚填写的待新建分区
        for tbl in &session.tables {
            let trimmed = tbl.target_schema.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                choices.push((trimmed.to_string(), true));
            }
        }

        let cur_sc = staged.target_schema.clone();
        let is_multi = session.tables.len() > 1;
        let default_all = session.merge_into_single;

        div()
            .id("imp-schema-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.io.import_schema_popover_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("imp-schema-popover-card")
                    .occlude()
                    .absolute()
                    .top(px(52.0))
                    .left(px(268.0))
                    .w(px(292.0))
                    .p(px(11.0))
                    .rounded(px(12.0))
                    .bg(pal.glass_hud)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(vec_icon(IconName::FolderOpen, 12.5, pal.accent))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("目标分区 (Schema)"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child("入库时自动建区"),
                            ),
                    )
                    // 已有分区 + 待建新分区列表
                    .child(
                        div()
                            .max_h(px(164.0))
                            .overflow_y_scrollbar()
                            .p(px(3.5))
                            .rounded(px(8.5))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(choices.into_iter().enumerate().map(|(i, (sc_name, is_pending_new))| {
                                let is_active = cur_sc == sc_name;
                                let display = if sc_name == "main" {
                                    "默认分区 (main)".to_string()
                                } else {
                                    sc_name.clone()
                                };
                                let sc_pick = sc_name.clone();
                                let sc_all = sc_name.clone();
                                div()
                                    .id(("imp-sc-opt", i))
                                    .group("sc-opt")
                                    .cursor_pointer()
                                    .h(px(30.0))
                                    .px(px(8.5))
                                    .rounded(px(6.5))
                                    .when(is_active, |d| d.bg(pal.accent_soft))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_import_target_schema(
                                            sc_pick.clone(),
                                            default_all,
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .text_size(ts.caption)
                                                    .font_weight(if is_active {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_active {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_primary
                                                    })
                                                    .child(display),
                                            )
                                            .when(is_pending_new, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(4.5))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.accent_soft)
                                                        .text_size(px(8.5))
                                                        .text_color(pal.accent)
                                                        .child("新"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(is_multi && !default_all, |d| {
                                                d.child(
                                                    div()
                                                        .id(("imp-sc-all-btn", i))
                                                        .cursor_pointer()
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .rounded_full()
                                                        .bg(pal.surface)
                                                        .border_1()
                                                        .border_color(pal.border)
                                                        .opacity(0.0)
                                                        .group_hover("sc-opt", |s| s.opacity(1.0))
                                                        .hover(|s| {
                                                            s.border_color(pal.accent_border)
                                                                .text_color(pal.accent)
                                                        })
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_muted)
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, win, cx| {
                                                                cx.stop_propagation();
                                                                this.apply_import_target_schema(
                                                                    sc_all.clone(),
                                                                    true,
                                                                    win,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("全部"),
                                                )
                                            })
                                            .when(is_active, |d| {
                                                d.child(vec_icon(
                                                    IconName::Check,
                                                    11.5,
                                                    pal.accent,
                                                ))
                                            }),
                                    )
                            })),
                    )
                    // 新建分区直输区
                    .child(
                        div()
                            .pt(px(8.0))
                            .border_t_1()
                            .border_color(pal.hairline)
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .h(px(30.0))
                                    .px(px(9.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(vec_icon(IconName::Plus, 12.0, pal.accent))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_primary)
                                            .child(
                                                Input::new(&self.io.import_new_schema_input)
                                                    .appearance(false),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(6.0))
                                    .when(is_multi, |el| {
                                        el.child(
                                            div()
                                                .id("imp-sc-create-all")
                                                .cursor_pointer()
                                                .h(px(25.0))
                                                .px(px(10.0))
                                                .rounded_full()
                                                .bg(pal.surface_subtle)
                                                .border_1()
                                                .border_color(pal.border_strong)
                                                .hover(|s| {
                                                    s.border_color(pal.accent_border)
                                                        .text_color(pal.accent)
                                                })
                                                .flex()
                                                .items_center()
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_secondary)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    let raw = this
                                                        .io.import_new_schema_input
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_string();
                                                    if !raw.is_empty() {
                                                        this.apply_import_target_schema(
                                                            raw, true, win, cx,
                                                        );
                                                        this.io.import_new_schema_input.update(
                                                            cx,
                                                            |s, cx| s.set_value("", win, cx),
                                                        );
                                                    }
                                                }))
                                                .child("全部表用此区"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("imp-sc-create-one")
                                            .cursor_pointer()
                                            .h(px(25.0))
                                            .px(px(11.0))
                                            .rounded_full()
                                            .bg(pal.accent)
                                            .hover(|s| s.opacity(0.9))
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent_fg)
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                let raw = this
                                                    .io.import_new_schema_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                if !raw.is_empty() {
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
                                            .child(if default_all {
                                                "新建并应用"
                                            } else {
                                                "设为新分区"
                                            }),
                                    ),
                            ),
                    ),
            )
    }

    /// 原生级微型拨动开关（28×16px）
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

impl crate::workspace_state::IoTransferState {
    /// 初始化纯净 v4.5.5 导入与批量导出输入状态及事件订阅（含批量多口令密码池回车解锁）
    pub(crate) fn init_for_workspace(
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        use aurry_proto::ExportFormat;
        use gpui_kit::component::input::{InputEvent, InputState};

        let import_table_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入导入后的表名"));
        let import_header_row_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("1");
            st.set_value("1", window, cx);
            st
        });
        let import_merged_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入合并后的总表名"));
        let import_new_schema_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新分区名（如：2026审计）"));
        let import_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 1 个或多个密码（逗号 / 分号 / 空格分隔），回车批量解锁全部")
        });
        let folio_export_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索表名或拼音首字母…"));

        cx.subscribe_in(
            &folio_export_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_table_name_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = state.read(cx).value().trim().to_string();
                    if let Some(staged) = this.snapshot.import_session.as_ref().and_then(|s| {
                        s.inspected_table_id
                            .as_deref()
                            .and_then(|id| s.tables.iter().find(|t| t.id == id))
                            .or_else(|| s.tables.first())
                    }) {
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

        cx.subscribe_in(
            &import_password_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = state.read(cx).value().to_string();
                    let has_locked = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .is_some_and(|s| !s.locked_files.is_empty());
                    if has_locked {
                        let rem = this.io.import_remember_password;
                        this.apply_action(
                            WorkbenchAction::UnlockAllLockedImportFiles {
                                passwords: vec![raw],
                                remember_in_vault: rem,
                            },
                            "用户",
                            window,
                            cx,
                        );
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                    }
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
            import_password_input,
            import_remember_password: true,
            import_inspect_scroll_handle: UniformListScrollHandle::new(),
            import_inspect_h_scroll_handle: ScrollHandle::new(),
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
        }
    }
}
