//! 一体化极净工作台 · 左侧可折叠表与字段树 + 满幅索引概览 + 零表极简入场画布
//!
//! 视觉与交互基准：Linear / Zed / TablePlus 极净单色精密主义
//! - 零套盒、零霓虹外发光、零五色胶囊：严格发丝线与中性明度阶梯分隔空间；
//! - 左侧 268px 可折叠目录树（⌘B）：支持完整两行表名、原地展开全量列与密级、原地重命名、单击直开数据表；
//! - 零表欢迎画布克制安静，拖入文件或一键导入即刻进入工作态。

use std::path::PathBuf;

use aurry_proto::{FolioTableCard, SensitivityLevel, SheetColumn, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{format_cn_table_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::folio_inspector::{
    FolioSortMode, first_matching_column_name, format_full_table_tooltip, next_sensitivity_cycle,
};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, CodeChamberMode};

/// 左侧表树中紧凑的等宽字段短类型标记
fn short_col_type_tag(col: &SheetColumn) -> &'static str {
    let u = col.data_type.to_ascii_uppercase();
    if u.contains("INT") || u.contains("HUGE") {
        "INT"
    } else if u.contains("DEC") || u.contains("NUM") || u.contains("DOUBLE") || u.contains("FLOAT") {
        "DEC"
    } else if u.contains("TIMESTAMP") {
        "TS"
    } else if u.contains("DATE") || u.contains("TIME") {
        "DATE"
    } else if u.contains("BOOL") {
        "BOOL"
    } else if u.contains("JSON") || u.contains("STRUCT") || u.contains("LIST") || u.contains("MAP") {
        "JSON"
    } else if u.contains("BLOB") {
        "BIN"
    } else {
        "TXT"
    }
}

impl AurryWorkspace {
    /// 通用极简无框侧栏折叠切换钮（复用于 Folio 与 Sheet 顶栏）
    pub(crate) fn render_sidebar_toggle_btn(
        &self,
        id: &'static str,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.folio.sidebar_open;
        let tip = if cfg!(target_os = "macos") {
            if open {
                "收起数据表目录 (⌘B)"
            } else {
                "展开数据表目录 (⌘B)"
            }
        } else if open {
            "收起数据表目录 (Ctrl+B)"
        } else {
            "展开数据表目录 (Ctrl+B)"
        };
        div()
            .id(id)
            .cursor_pointer()
            .flex_shrink_0()
            .size(px(26.0))
            .rounded(px(6.0))
            .bg(if open {
                pal.surface_subtle
            } else {
                Hsla::transparent_black()
            })
            .hover(|s| s.bg(pal.surface_hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.folio.sidebar_open = !this.folio.sidebar_open;
                cx.notify();
            }))
            .child(vec_icon(
                IconName::PanelLeft,
                13.5,
                if open { pal.ink_primary } else { pal.ink_muted },
            ))
    }

    /// 极净单色工作台顶栏（无彩色胶囊、无边框噪音）
    pub(crate) fn render_folio_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();

        let telemetry_badge = if is_mem {
            format!("{} 张表 · 内存库", total_tables)
        } else {
            let size_mb = self
                .snapshot
                .file_size_bytes
                .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "本地库".into());
            format!("{} 张表 · {}", total_tables, size_mb)
        };

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(total_tables > 0, |el| {
                        el.child(self.render_sidebar_toggle_btn("folio-sidebar-toggle", pal, cx))
                    })
                    .child(
                        div()
                            .id("folio-db-plaque")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .bg(if self.db_menu_open {
                                pal.surface_subtle
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(|s| s.bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.db_menu_open = !this.db_menu_open;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(6.0))
                                    .rounded_full()
                                    .bg(if is_mem { pal.accent } else { pal.jade_ok }),
                            )
                            .child(
                                div()
                                    .max_w(px(220.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(db_title),
                            )
                            .child(vec_icon(IconName::ChevronDown, 11.0, pal.ink_faint)),
                    )
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .pl(px(4.0))
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child(telemetry_badge),
                        )
                    })
                    .when(self.snapshot.can_restore_deleted, |el| {
                        el.child(
                            div()
                                .id("folio-restore-deleted-btn")
                                .cursor_pointer()
                                .ml(px(4.0))
                                .h(px(24.0))
                                .px(px(7.5))
                                .rounded(px(5.5))
                                .hover(|s| s.bg(pal.surface_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::RestoreLastDeletedTable,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("已还原刚移除的数据表", cx);
                                }))
                                .child(vec_icon(IconName::Undo2, 11.5, pal.accent))
                                .child("还原表"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("folio-import-files-pill")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .tooltip(|w, cx| {
                                Tooltip::new("导入数据（支持拖入文件或文件夹）").build(w, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowDownToLine, 12.5, pal.ink_secondary))
                            .child("导入"),
                    )
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .id("folio-export-all-pill")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .tooltip(|w, cx| Tooltip::new("批量导出数据表").build(w, cx))
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.open_export_staging_stage(win, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpFromLine, 12.5, pal.ink_secondary))
                                .child("导出"),
                        )
                    })
                    .when(total_tables > 0 && is_mem, |el| {
                        el.child(
                            div()
                                .id("folio-quick-save-db")
                                .cursor_pointer()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(pal.surface_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|w, cx| Tooltip::new("存盘为本地数据库文件").build(w, cx))
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.pick_and_save_memory_db(false, win, cx);
                                }))
                                .child(vec_icon(IconName::Save, 12.5, pal.ink_muted)),
                        )
                    })
                    .child(div().mx(px(4.0)).w(px(1.0)).h(px(14.0)).bg(pal.hairline))
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    /// 计算经过分区筛选、拼音过滤与排序后的有序数据表列表（侧栏树与概览共享同一真相源）
    fn filtered_sorted_folio_cards(&self, cx: &Context<Self>) -> (Vec<FolioTableCard>, String) {
        let search_kw = self
            .folio_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let mut cards: Vec<FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| match &self.selected_schema_filter {
                None => true,
                Some((cat, sc)) => &c.table_ref.catalog == cat && &c.table_ref.schema == sc,
            })
            .filter(|c| {
                search_kw.is_empty()
                    || matches_pinyin_text(&c.table_ref.name, &search_kw)
                    || matches_pinyin_text(&c.table_ref.schema, &search_kw)
                    || c.provenance
                        .as_deref()
                        .is_some_and(|n| matches_pinyin_text(n, &search_kw))
                    || c.columns
                        .iter()
                        .any(|col| matches_pinyin_text(&col.name, &search_kw))
                    || c.preview_headers
                        .iter()
                        .any(|h| matches_pinyin_text(h, &search_kw))
            })
            .cloned()
            .collect();

        if self.folio.sort_mode == FolioSortMode::Default && !self.snapshot.recent_tables.is_empty()
        {
            let recents = &self.snapshot.recent_tables;
            cards.sort_by_key(|c| {
                recents
                    .iter()
                    .position(|r| r == &c.table_ref)
                    .unwrap_or(usize::MAX)
            });
        } else {
            self.folio.sort_mode.sort_cards(&mut cards);
        }
        (cards, search_kw)
    }

    /// 左侧贴边一体化「数据表与字段树」（TablePlus / Zed 建筑平面：零外框套盒、完整换行表名、原地展开看列与密级、原地重命名）
    pub(crate) fn render_unified_table_sidebar(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_tables = self.snapshot.folio_cards.len();
        let (cards, search_kw) = self.filtered_sorted_folio_cards(cx);
        let visible_len = cards.len();
        let focused = self.snapshot.focused_table.as_ref();
        let show_schema_tabs = self.snapshot.schemas.len() > 1
            || self
                .snapshot
                .schemas
                .iter()
                .any(|s| s.name != "main" || s.is_external);
        let all_active = self.selected_schema_filter.is_none();
        let cur_sort = self.folio.sort_mode;
        let has_expanded = !self.folio.expanded_tables.is_empty();
        let ws_entity = cx.entity();

        div()
            .id("unified-table-sidebar")
            .w(px(268.0))
            .flex_shrink_0()
            .h_full()
            .bg(pal.surface)
            .border_r_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .overflow_hidden()
            // 1. 顶部精简拼音检索框（搜表名 + 分区 + 全量列名）
            .child(
                div()
                    .px(px(10.0))
                    .pt(px(10.0))
                    .pb(px(6.0))
                    .flex_shrink_0()
                    .child(render_precision_search_box(
                        "sidebar-table-search",
                        &self.folio_search_input,
                        pal.accent,
                        if search_kw.is_empty() {
                            None
                        } else {
                            Some(format!("{}/{}", visible_len, total_tables))
                        },
                        pal,
                        ts,
                        cx,
                    )),
            )
            // 2. 分区切换细轨（仅存在多分区或外联参考库时轻现）
            .when(show_schema_tabs, |el| {
                el.child(
                    div()
                        .px(px(10.0))
                        .pb(px(6.0))
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id("sb-sc-all")
                                .cursor_pointer()
                                .px(px(6.5))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .bg(if all_active {
                                    pal.surface_subtle
                                } else {
                                    Hsla::transparent_black()
                                })
                                .hover(|s| s.bg(pal.surface_hover))
                                .text_size(px(11.0))
                                .font_weight(if all_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if all_active {
                                    pal.ink_primary
                                } else {
                                    pal.ink_muted
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selected_schema_filter = None;
                                    cx.notify();
                                }))
                                .child(format!("全部 {}", total_tables)),
                        )
                        .children(self.snapshot.schemas.iter().enumerate().map(|(si, sc)| {
                            let key = (sc.catalog.clone(), sc.name.clone());
                            let active = self.selected_schema_filter.as_ref() == Some(&key);
                            let label = format!("{} {}", sc.display_name(), sc.table_count);
                            div()
                                .id(("sb-sc-item", si))
                                .cursor_pointer()
                                .px(px(6.5))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .bg(if active {
                                    pal.surface_subtle
                                } else {
                                    Hsla::transparent_black()
                                })
                                .hover(|s| s.bg(pal.surface_hover))
                                .text_size(px(11.0))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active {
                                    pal.ink_primary
                                } else {
                                    pal.ink_muted
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.selected_schema_filter = Some(key.clone());
                                    cx.notify();
                                }))
                                .child(label)
                        })),
                )
            })
            // 3. 极静分段标头（表数量 + 一键折叠 + 极简排序字标）
            .child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(10.5))
                    .text_color(pal.ink_faint)
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("数据表 · {}", visible_len)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(has_expanded, |d| {
                                d.child(
                                    div()
                                        .id("sb-collapse-all")
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.folio.expanded_tables.clear();
                                            cx.notify();
                                        }))
                                        .child("收起列"),
                                )
                            })
                            .when(total_tables >= 2, |d| {
                                d.child(
                                    div()
                                        .id("sb-sort-cycle")
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .text_color(if cur_sort != FolioSortMode::Default {
                                            pal.accent
                                        } else {
                                            pal.ink_faint
                                        })
                                        .tooltip(|w, cx| {
                                            Tooltip::new("切换排序：默认 → 名称 → 行数").build(w, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.folio.sort_mode =
                                                this.folio.sort_mode.cycle_next();
                                            cx.notify();
                                        }))
                                        .child(cur_sort.label_cn()),
                                )
                            }),
                    ),
            )
            // 4. 可滚动表与字段双层树（表名完整自然换行，点三角原地展开全量列）
            .child(
                div()
                    .id("unified-sidebar-tree-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .px(px(6.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .when(cards.is_empty(), |d| {
                        d.child(
                            div()
                                .py(px(28.0))
                                .px(px(12.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child("未找到匹配的数据表或字段"),
                        )
                    })
                    .children(cards.into_iter().enumerate().map(|(idx, card)| {
                        let is_active = focused == Some(&card.table_ref);
                        let is_renaming =
                            self.folio.renaming_table.as_ref() == Some(&card.table_ref);
                        let col_match_name = first_matching_column_name(&card, &search_kw);
                        let is_expanded = self.folio.expanded_tables.contains(&card.table_ref)
                            || col_match_name.is_some();
                        self.render_sidebar_table_node(
                            idx,
                            card,
                            is_active,
                            is_renaming,
                            is_expanded,
                            &search_kw,
                            ws_entity.clone(),
                            pal,
                            ts,
                            cx,
                        )
                    })),
            )
            // 5. 极静贴底快速导入/批量导出足栏
            .child(
                div()
                    .h(px(36.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("sb-footer-import")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.5))
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::Plus, 11.5, pal.ink_muted))
                            .child("导入表"),
                    )
                    .child(div().w(px(1.0)).h(px(12.0)).bg(pal.hairline))
                    .child(
                        div()
                            .id("sb-footer-export")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.5))
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.open_export_staging_stage(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowUpFromLine, 11.0, pal.ink_muted))
                            .child("批量导出"),
                    ),
            )
    }

    /// 单个表节点（含完整换行表名、原地重命名态、悬停重命名笔图标与原地展开的字段列表）
    #[allow(clippy::too_many_arguments)]
    fn render_sidebar_table_node(
        &self,
        idx: usize,
        card: FolioTableCard,
        is_active: bool,
        is_renaming: bool,
        is_expanded: bool,
        search_kw: &str,
        ws_entity: Entity<Self>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let tref = card.table_ref.clone();
        let tref_open = tref.clone();
        let tref_expand = tref.clone();
        let tref_rename = tref.clone();
        let tref_ctx = tref.clone();
        let is_ext = tref.is_external;
        let is_view = tref.is_view;
        let tip = format_full_table_tooltip(&card);
        let row_lbl = format_cn_table_rows(card.row_count, is_view);
        let row_grp = SharedString::from(format!("sbt-{}", idx));
        let row_grp_rn = row_grp.clone();
        let cols_for_tree: Vec<SheetColumn> = if is_expanded {
            if !search_kw.is_empty()
                && !matches_pinyin_text(&card.table_ref.name, search_kw)
                && !matches_pinyin_text(&card.table_ref.schema, search_kw)
            {
                card.columns
                    .iter()
                    .filter(|c| matches_pinyin_text(&c.name, search_kw))
                    .cloned()
                    .collect()
            } else {
                card.columns.clone()
            }
        } else {
            Vec::new()
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(if is_renaming {
                div()
                    .px(px(6.0))
                    .py(px(4.0))
                    .child(self.render_inline_table_rename_editor("sb-rn", true, pal, ts, cx))
                    .into_any_element()
            } else {
                div()
                    .id(("sb-tbl-row", idx))
                    .group(row_grp)
                    .cursor_pointer()
                    .relative()
                    .w_full()
                    .pl(px(6.0))
                    .pr(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(if is_active {
                        pal.surface_subtle
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(|s| s.bg(pal.surface_hover))
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.open_table_from_folio(tref_open.clone(), win, cx);
                    }))
                    .context_menu(move |menu, win, cx| {
                        Self::build_table_context_menu(
                            menu,
                            ws_entity.clone(),
                            tref_ctx.clone(),
                            is_ext,
                            is_expanded,
                            win,
                            cx,
                        )
                    })
                    .flex()
                    .items_start()
                    .gap(px(4.5))
                    // 左侧 2px 精密焦点竖丝（Linear / Zed 风格）
                    .when(is_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(5.0))
                                .bottom(px(5.0))
                                .w(px(2.0))
                                .rounded_full()
                                .bg(pal.accent),
                        )
                    })
                    // 字段树展开/折叠小三角（独立热区，点击不切换右侧当前表！）
                    .child(
                        div()
                            .id(("sb-tbl-exp", idx))
                            .cursor_pointer()
                            .flex_shrink_0()
                            .mt(px(1.5))
                            .size(px(16.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(pal.border))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_table_columns_expanded(tref_expand.clone(), cx);
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(move |w, cx| {
                                Tooltip::new(if is_expanded {
                                    "收起字段列表"
                                } else {
                                    "展开查看该表全部字段"
                                })
                                .build(w, cx)
                            })
                            .child(vec_icon(
                                if is_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                },
                                11.0,
                                pal.ink_faint,
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .mt(px(2.5))
                            .child(vec_icon(
                                if is_view {
                                    IconName::Eye
                                } else {
                                    IconName::Table2
                                },
                                12.0,
                                if is_active {
                                    pal.accent
                                } else {
                                    pal.ink_muted
                                },
                            )),
                    )
                    // 完整可换行表名 + 静默行列度量
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(12.5))
                                    .line_height(relative(1.32))
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_active {
                                        pal.ink_primary
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .child(card.table_ref.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child(format!("{} · {}列", row_lbl, card.column_count))
                                    .when(card.has_secret_columns, |d| {
                                        d.child(
                                            div()
                                                .size(px(4.5))
                                                .rounded_full()
                                                .bg(pal.amber_warn),
                                        )
                                    }),
                            ),
                    )
                    // 悬停才轻现的原地重命名笔图标
                    .when(!is_ext, |d| {
                        d.child(
                            div()
                                .id(("sb-tbl-rn-btn", idx))
                                .cursor_pointer()
                                .flex_shrink_0()
                                .mt(px(1.0))
                                .size(px(20.0))
                                .rounded(px(4.5))
                                .opacity(0.0)
                                .group_hover(row_grp_rn, |s| s.opacity(1.0))
                                .hover(|s| s.bg(pal.border))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    cx.stop_propagation();
                                    this.begin_table_rename(tref_rename.clone(), win, cx);
                                }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|w, cx| Tooltip::new("重命名表").build(w, cx))
                                .child(vec_icon(IconName::FilePenLine, 11.0, pal.ink_muted)),
                        )
                    })
                    .into_any_element()
            })
            // 原地展开的全量字段子列表（不切表即可浏览任意表字段、复制列名、切换涉密等级）
            .when(is_expanded && !cols_for_tree.is_empty(), |node| {
                let tref_col_base = card.table_ref.clone();
                let search_hit_active = !search_kw.is_empty();
                let kw_owned = search_kw.to_string();
                node.child(
                    div()
                        .ml(px(15.0))
                        .pl(px(9.0))
                        .my(px(2.0))
                        .border_l_1()
                        .border_color(pal.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .children(cols_for_tree.into_iter().enumerate().map(|(ci, col)| {
                            let col_name_copy = col.name.clone();
                            let col_name_sens = col.name.clone();
                            let tbl_for_sens = tref_col_base.clone();
                            let cur_sens = col.sensitivity;
                            let type_tag = short_col_type_tag(&col);
                            let full_type = col.data_type.clone();
                            let is_hit = search_hit_active
                                && matches_pinyin_text(&col.name, &kw_owned);
                            let (sens_col, sens_tip) = match cur_sens {
                                SensitivityLevel::Public => (pal.ink_faint.opacity(0.45), "公开列 · 点击切换密级"),
                                SensitivityLevel::Sensitive => (pal.amber_warn, "敏感列 · 点击切换密级"),
                                SensitivityLevel::Secret => (pal.cinnabar_danger, "涉密列（空气锁脱敏） · 点击切换密级"),
                            };
                            let uid = idx * 4096 + ci;
                            div()
                                .id(("sb-col-row", uid))
                                .cursor_pointer()
                                .h(px(24.0))
                                .px(px(6.0))
                                .rounded(px(4.5))
                                .hover(|s| s.bg(pal.surface_hover))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .tooltip(move |w, cx| {
                                    Tooltip::new(format!(
                                        "{} ({})\n点击复制列名",
                                        col_name_copy, full_type
                                    ))
                                    .build(w, cx)
                                })
                                .on_click(cx.listener({
                                    let cp = col.name.clone();
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            cp.clone(),
                                        ));
                                        this.show_ephemeral_toast(
                                            format!("已复制列名「{}」", cp),
                                            cx,
                                        );
                                    }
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
                                                .id(("sb-col-sens", uid))
                                                .cursor_pointer()
                                                .flex_shrink_0()
                                                .size(px(14.0))
                                                .rounded(px(3.5))
                                                .hover(|s| s.bg(pal.border))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .tooltip(move |w, cx| {
                                                    Tooltip::new(sens_tip).build(w, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    cx.stop_propagation();
                                                    let next = next_sensitivity_cycle(cur_sens);
                                                    this.apply_action(
                                                        WorkbenchAction::SetColumnSensitivity {
                                                            table: tbl_for_sens.clone(),
                                                            column: col_name_sens.clone(),
                                                            level: next,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    div()
                                                        .size(px(5.0))
                                                        .rounded_full()
                                                        .bg(sens_col),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(11.5))
                                                .font_weight(if is_hit {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_hit {
                                                    pal.accent
                                                } else {
                                                    pal.ink_secondary
                                                })
                                                .child(col.name),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(mono_font_family())
                                        .text_size(px(9.5))
                                        .text_color(pal.ink_faint)
                                        .child(type_tag),
                                )
                        })),
                )
            })
    }

    /// 右侧满幅瑞士极简表索引（仅在库内有表但当前尚未打开某张表时展示，零套盒、发丝线行）
    pub(crate) fn render_folio_overview_pane(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (cards, _) = self.filtered_sorted_folio_cards(cx);
        let total = cards.len();

        div()
            .size_full()
            .bg(pal.canvas)
            .flex()
            .flex_col()
            .overflow_hidden()
            .when_some(
                self.render_shadow_stage_review_bar("folio", pal, ts, cx),
                |el, bar| el.child(div().px(px(28.0)).pt(px(12.0)).child(bar)),
            )
            // 极静列头行
            .child(
                div()
                    .w_full()
                    .h(px(34.0))
                    .flex_shrink_0()
                    .px(px(28.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.ink_faint)
                    .child(div().w(px(300.0)).flex_shrink_0().child(format!("数据表 ({})", total)))
                    .child(div().flex_1().min_w_0().child("主要字段"))
                    .child(div().w(px(96.0)).flex_shrink_0().text_right().child("规模")),
            )
            // 满幅发丝线表清单（零外框卡片）
            .child(
                div()
                    .id("folio-overview-list-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .children(cards.into_iter().enumerate().map(|(i, card)| {
                        let tref_open = card.table_ref.clone();
                        let col_preview: String = card
                            .columns
                            .iter()
                            .take(6)
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        let more = card.column_count.saturating_sub(6);
                        let cols_summary = if more > 0 {
                            format!("{} +{}", col_preview, more)
                        } else {
                            col_preview
                        };
                        let rows_lbl = format_cn_table_rows(card.row_count, card.table_ref.is_view);

                        div()
                            .id(("ov-row", i))
                            .cursor_pointer()
                            .w_full()
                            .px(px(28.0))
                            .py(px(11.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .hover(|s| s.bg(pal.surface_subtle))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.open_table_from_folio(tref_open.clone(), win, cx);
                            }))
                            .flex()
                            .items_center()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .w(px(300.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(
                                        if card.table_ref.is_view {
                                            IconName::Eye
                                        } else {
                                            IconName::Table2
                                        },
                                        13.0,
                                        pal.ink_muted,
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(card.table_ref.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child(cols_summary),
                            )
                            .child(
                                div()
                                    .w(px(96.0))
                                    .flex_shrink_0()
                                    .text_right()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child(format!("{} · {}列", rows_lbl, card.column_count)),
                            )
                    })),
            )
    }

    /// 零表空工作区极简入场画布（Linear / Zed 克制美学：零光晕、零噪音背景、一眼即达）
    pub(crate) fn render_folio_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recent_dbs: Vec<PathBuf> = self
            .snapshot
            .recent_user_dbs
            .iter()
            .map(|r| r.path.clone())
            .filter(|p| p.exists())
            .take(3)
            .collect();

        div()
            .size_full()
            .bg(pal.canvas)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(32.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(480.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(24.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(44.0))
                                    .rounded(px(12.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::Orbit, 20.0, pal.ink_primary)),
                            )
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("导入数据，即刻开始分析"),
                            )
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child("支持拖入 Excel、WPS、CSV、Parquet、JSON、ZIP 或 DuckDB 文件"),
                            ),
                    )
                    // 主操作组（唯一实色主按钮 + 两个克制发丝线次按钮）
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("empty-import-primary")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(16.0))
                                    .rounded(px(8.0))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.pick_and_import_files(win, cx);
                                    }))
                                    .child(vec_icon(IconName::ArrowDownToLine, 13.0, pal.accent_fg))
                                    .child("导入文件或文件夹"),
                            )
                            .child(
                                div()
                                    .id("empty-paste-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(13.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.import_from_clipboard(win, cx);
                                    }))
                                    .child(vec_icon(IconName::Clipboard, 12.5, pal.ink_muted))
                                    .child("剪贴板粘贴"),
                            )
                            .child(
                                div()
                                    .id("empty-demo-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(13.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::SeedSampleAuditWorkspace,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::Sparkles, 12.5, pal.ink_muted))
                                    .child("示例数据"),
                            ),
                    )
                    // 最近打开的本地数据库（若有）
                    .when(!recent_dbs.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .pt(px(8.0))
                                .border_t_1()
                                .border_color(pal.hairline)
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_faint)
                                        .child("最近打开的数据库"),
                                )
                                .children(recent_dbs.into_iter().enumerate().map(|(i, path)| {
                                    let name = path
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("数据库")
                                        .to_string();
                                    let p_open = path.clone();
                                    div()
                                        .id(("empty-recent-db", i))
                                        .cursor_pointer()
                                        .h(px(32.0))
                                        .px(px(8.0))
                                        .rounded(px(6.0))
                                        .hover(|s| s.bg(pal.surface_subtle))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::OpenUserDatabase {
                                                    path: p_open.clone(),
                                                    create: false,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(7.0))
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_primary)
                                                .child(vec_icon(
                                                    IconName::Database,
                                                    12.5,
                                                    pal.ink_muted,
                                                ))
                                                .child(name),
                                        )
                                        .child(vec_icon(
                                            IconName::ChevronRight,
                                            11.5,
                                            pal.ink_faint,
                                        ))
                                })),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.ink_faint)
                            .child("纯本地 DuckDB 计算 · 空气锁保护敏感字段"),
                    ),
            )
    }

    pub(crate) fn open_table_from_folio(
        &mut self,
        table_ref: aurry_proto::TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet.selection_anchor = None;
        self.sheet.selection_focus = None;
        self.sheet.column_profile = None;
        self.sheet.open_filter_column = None;
        self.apply_action(
            WorkbenchAction::FocusTable { table: table_ref },
            "用户",
            window,
            cx,
        );
    }

    fn build_table_context_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        view_entity: Entity<Self>,
        ctx_ref: TableRef,
        is_ext: bool,
        is_expanded: bool,
        _win: &mut Window,
        _cx: &mut App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let v1 = view_entity.clone();
        let r1 = ctx_ref.clone();
        let v_exp_cols = view_entity.clone();
        let r_exp_cols = ctx_ref.clone();
        let v_rn = view_entity.clone();
        let r_rn = ctx_ref.clone();
        let v_cp = view_entity.clone();
        let r_cp = ctx_ref.clone();
        let v_sql = view_entity.clone();
        let r_sql = ctx_ref.clone();
        let v_exp = view_entity.clone();
        let r_exp = ctx_ref.clone();
        let v_del = view_entity;
        let r_del = ctx_ref;

        let mut m = menu
            .item(
                PopupMenuItem::new("打开数据表")
                    .icon(IconName::Table2)
                    .on_click(move |_, win, cx| {
                        let tbl = r1.clone();
                        v1.update(cx, |this, cx| {
                            this.open_table_from_folio(tbl, win, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(if is_expanded { "收起字段列表" } else { "展开字段列表" })
                    .icon(IconName::Columns3)
                    .on_click(move |_, _, cx| {
                        let tbl = r_exp_cols.clone();
                        v_exp_cols.update(cx, |this, cx| {
                            this.toggle_table_columns_expanded(tbl, cx);
                        });
                    }),
            );

        if !is_ext {
            m = m.item(
                PopupMenuItem::new("重命名表")
                    .icon(IconName::FilePenLine)
                    .on_click(move |_, win, cx| {
                        let tbl = r_rn.clone();
                        v_rn.update(cx, |this, cx| {
                            this.begin_table_rename(tbl, win, cx);
                        });
                    }),
            );
        }

        m = m
            .item(
                PopupMenuItem::new("复制完整表名")
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        let name = r_cp.name.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                        v_cp.update(cx, |this, cx| {
                            this.show_ephemeral_toast(format!("已复制表名「{}」", name), cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("用 SQL 查询此表")
                    .icon(IconName::CodeXml)
                    .on_click(move |_, win, cx| {
                        let tbl = r_sql.clone();
                        let sql = format!("SELECT *\nFROM {}\nLIMIT 200;", tbl.qualified_sql());
                        v_sql.update(cx, |this, cx| {
                            this.open_table_from_folio(tbl, win, cx);
                            this.sheet.sql_pane_open = true;
                            this.sheet.code_chamber_mode = CodeChamberMode::Sql;
                            this.sheet.sql_editor.update(cx, |ed, cx| {
                                ed.set_value(sql.clone(), win, cx);
                                ed.focus(win, cx);
                            });
                            cx.notify();
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("导出此表…")
                    .icon(IconName::ArrowUpFromLine)
                    .on_click(move |_, win, cx| {
                        let tbl = r_exp.clone();
                        v_exp.update(cx, |this, cx| {
                            this.io.folio_export_selected.clear();
                            this.io.folio_export_selected.insert(tbl.clone());
                            this.io.export_inspected_table = Some(tbl);
                            this.open_export_staging_stage(win, cx);
                        });
                    }),
            );

        if !is_ext {
            m.separator().item(
                PopupMenuItem::new("移除此表")
                    .icon(IconName::Trash)
                    .danger()
                    .on_click(move |_, win, cx| {
                        let tbl = r_del.clone();
                        v_del.update(cx, |this, cx| {
                            this.apply_action(
                                WorkbenchAction::SoftDeleteTable { table: tbl },
                                "用户",
                                win,
                                cx,
                            );
                        });
                    }),
            )
        } else {
            m
        }
    }
}
