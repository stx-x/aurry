#![allow(dead_code)]

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use aurry_proto::{ExportFormat, FolioTableCard, FolioViewMode, WorkbenchAction};
use aurry_storage::cn_format::{
    cn_date_weekday_label, format_cn_rows, format_cn_table_rows, format_warm_time,
    greeting_for_now, matches_pinyin_text,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ascii_pond::render_ambient_pond_entity;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 库表空间的极简中文顶栏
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
            format!("{} 张表 · 纯内存", total_tables)
        } else {
            let size_mb = self
                .snapshot
                .file_size_bytes
                .map(|b| format!("{:.2} MB", b as f64 / (1024.0 * 1024.0)))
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
                    .gap(px(10.0))
                    .when(total_tables > 0, |el| {
                        el.child(self.render_sidebar_toggle_button(pal, cx))
                    })
                    // 数据库选择铭牌
                    .child(
                        div()
                            .id("folio-db-plaque")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(if self.db_menu_open {
                                pal.accent_border
                            } else {
                                pal.border_strong
                            })
                            .hover(|s| s.border_color(pal.accent_border).bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.db_menu_open = !this.db_menu_open;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(6.5))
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(db_title),
                            )
                            .child(vec_icon(IconName::ChevronDown, 11.5, pal.ink_muted)),
                    )
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(telemetry_badge),
                        )
                    })
                    .when(self.snapshot.can_restore_deleted, |el| {
                        el.child(
                            div()
                                .id("folio-restore-deleted-btn")
                                .cursor_pointer()
                                .px(px(8.5))
                                .py(px(3.5))
                                .rounded(px(6.5))
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .hover(|s| s.bg(pal.surface_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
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
                    .gap(px(9.0))
                    // 共轭纯箭头导入药丸（↓_ 与导出 ↑_ 严格镜像共轭，无文字噪音）
                    .child(
                        div()
                            .id("folio-import-files-pill")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(12.0))
                            .rounded_full()
                            .bg(pal.chip_tint())
                            .border_1()
                            .border_color(pal.accent_border)
                            .hover(|s| s.bg(pal.accent_soft).border_color(pal.accent))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|window, cx| {
                                Tooltip::new("导入数据（支持拖入文件或文件夹）").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowDownToLine, 13.0, pal.accent)),
                    )
                    // 共轭纯箭头批量导出药丸（↑_ 与导入 ↓_ 严格对偶，点击直达全屏对偶「批量导出预演台」）
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .id("folio-export-all-pill")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(12.0))
                                .rounded_full()
                                .border_1()
                                .bg(pal.jade_soft)
                                .border_color(pal.jade_ok.opacity(0.55))
                                .hover(|s| s.border_color(pal.jade_ok).opacity(0.92))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|window, cx| {
                                    Tooltip::new("批量导出工作台（支持多表筛选、预览与脱敏导出）")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.open_export_staging_stage(win, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpFromLine, 13.0, pal.jade_ok)),
                        )
                    })
                    .when(total_tables > 0 && is_mem, |el| {
                        el.child(
                            div()
                                .id("folio-quick-save-db")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(12.0))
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
                                    Tooltip::new("存盘为本地用户库").build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.pick_and_save_memory_db(false, win, cx);
                                }))
                                .child(vec_icon(IconName::Save, 13.0, pal.ink_primary)),
                        )
                    })
                    .child(div().w(px(1.0)).h(px(14.0)).bg(pal.border))
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    pub(crate) fn render_folio_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_tables = self.snapshot.folio_cards.len();
        if total_tables == 0 {
            return self
                .render_empty_entry_canvas(pal, ts, window, cx)
                .into_any_element();
        }
        return self
            .render_sidebar_landing_canvas(pal, ts, cx)
            .into_any_element();

        #[allow(unreachable_code)]
        let pond_on = self.should_render_pond();
        let view_mode = self.snapshot.settings.folio_view_mode;
        let show_schema_tabs = self.snapshot.schemas.len() > 1
            || self
                .snapshot
                .schemas
                .iter()
                .any(|s| s.name != "main" || s.is_external);
        let search_kw = self
            .folio_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        let visible_cards: Arc<Vec<FolioTableCard>> = Arc::new(
            self.snapshot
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
                })
                .cloned()
                .collect(),
        );

        let recent_cards: Vec<FolioTableCard> = if search_kw.is_empty() {
            self.snapshot
                .recent_tables
                .iter()
                .filter_map(|rt| {
                    visible_cards
                        .iter()
                        .find(|c| &c.table_ref == rt)
                        .cloned()
                })
                .take(6)
                .collect()
        } else {
            Vec::new()
        };

        let all_active = self.selected_schema_filter.is_none();
        let schema_tabs: Vec<AnyElement> = if show_schema_tabs {
            self.snapshot
                .schemas
                .iter()
                .enumerate()
                .map(|(idx, sc)| {
                    let key = (sc.catalog.clone(), sc.name.clone());
                    let active = self.selected_schema_filter.as_ref() == Some(&key);
                    let is_ext = sc.is_external;
                    let title = sc.display_name();
                    let count = sc.table_count;
                    div()
                        .id(("schema-tab", idx))
                        .cursor_pointer()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .border_1()
                        .when(active, |d| {
                            d.bg(pal.accent_soft)
                                .border_color(pal.accent_border)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent)
                        })
                        .when(!active, |d| {
                            d.border_color(gpui_kit::transparent_black())
                                .text_color(pal.ink_muted)
                                .hover(|s| s.bg(pal.surface_subtle).text_color(pal.ink_primary))
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(ts.caption)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_schema_filter = Some(key.clone());
                            this.folio_list_scroll_handle
                                .scroll_to_item(0, ScrollStrategy::Top);
                            cx.notify();
                        }))
                        .when(is_ext, |d| {
                            d.child(vec_icon(IconName::Link2, 12.0, pal.accent))
                        })
                        .child(
                            div()
                                .max_w(px(140.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(title),
                        )
                        .child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(if active { pal.accent } else { pal.ink_faint })
                                .child(count.to_string()),
                        )
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };

        let section_title = match &self.selected_schema_filter {
            None => "全部数据表".to_string(),
            Some((_, sc)) if sc == "main" => "默认分区".to_string(),
            Some((_, sc)) => sc.clone(),
        };

        // 响应式多列虚拟化：无论 10 张还是 1,000 张表，仅实例化视口内约 6~12 行，锁定 120 FPS 丝滑切换与滚动
        let content_w = (f32::from(window.viewport_size().width) - 96.0).max(460.0);
        let cols_per_row: usize = match view_mode {
            FolioViewMode::CompactIndex => ((content_w + 10.0) / 248.0).floor().max(1.0) as usize,
            FolioViewMode::SampleStrip => 1,
            FolioViewMode::MatrixCard => ((content_w + 16.0) / 348.0).floor().max(1.0) as usize,
        };
        let row_h_px: f32 = match view_mode {
            FolioViewMode::CompactIndex => 54.0,
            FolioViewMode::SampleStrip => 154.0,
            FolioViewMode::MatrixCard => 230.0,
        };
        let visible_len = visible_cards.len();
        let data_rows = if visible_len == 0 {
            0
        } else {
            visible_len.div_ceil(cols_per_row)
        };
        let trailing_spacers: usize = match view_mode {
            FolioViewMode::CompactIndex => 3,
            FolioViewMode::SampleStrip => 1,
            FolioViewMode::MatrixCard => 1,
        };
        let total_vrows = data_rows + trailing_spacers;
        let cards_for_vlist = visible_cards.clone();

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            // 留白背景：实体隔离的动态 ASCII 锦鲤池塘（独立 30 FPS 刷新，零外层重排）
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.28,
                    cx,
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.should_render_pond() {
                        let x = f32::from(ev.position.x);
                        let y = (f32::from(ev.position.y) - 42.0).max(0.0);
                        this.pond.lock().feed_at(x, y);
                        cx.notify();
                    }
                }),
            )
            // 固定顶控轨：左侧分区过滤，右侧快搜 + 三态视图切换（始终触手可及）
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(44.0))
                    .pt(px(20.0))
                    .pb(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w_full()
                            .pb(px(12.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("schema-tab-all")
                                            .cursor_pointer()
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(7.0))
                                            .border_1()
                                            .when(all_active, |d| {
                                                d.bg(pal.accent_soft)
                                                    .border_color(pal.accent_border)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent)
                                            })
                                            .when(!all_active, |d| {
                                                d.border_color(gpui_kit::transparent_black())
                                                    .text_color(pal.ink_muted)
                                                    .hover(|s| {
                                                        s.bg(pal.surface_subtle)
                                                            .text_color(pal.ink_primary)
                                                    })
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(ts.caption)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.selected_schema_filter = None;
                                                this.folio_list_scroll_handle
                                                    .scroll_to_item(0, ScrollStrategy::Top);
                                                cx.notify();
                                            }))
                                            .child("全部")
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .text_color(if all_active {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_faint
                                                    })
                                                    .child(total_tables.to_string()),
                                            ),
                                    )
                                    .children(schema_tabs),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .when(total_tables >= 4, |el| {
                                        let match_hint = if search_kw.is_empty() {
                                            None
                                        } else {
                                            Some(format!("{}/{}", visible_len, total_tables))
                                        };
                                        el.child(
                                            div().w(px(238.0)).child(render_precision_search_box(
                                                "folio-search",
                                                &self.folio_search_input,
                                                pal.accent,
                                                match_hint,
                                                pal,
                                                ts,
                                                cx,
                                            )),
                                        )
                                    })
                                    .child(self.render_view_mode_switcher(view_mode, pal, ts, cx)),
                            ),
                    )
                    // 影子草稿区待审核条（仅当 `__aurry_stage` 存在草稿表时呈现，平时零占空）
                    .when_some(
                        self.render_shadow_stage_review_bar("folio", pal, ts, cx),
                        |el, bar| el.child(bar),
                    )
                    // 建筑感「最近打开」速览玻璃浮卡（清晰大字号表名 + 行列规模 + 预览字段，一目了然）
                    .when(!recent_cards.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.5))
                                        .child(
                                            div()
                                                .size(px(6.0))
                                                .rounded_full()
                                                .bg(pal.accent),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.caption)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.ink_secondary)
                                                .child("最近打开"),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_stretch()
                                        .gap(px(11.0))
                                        .children(recent_cards.into_iter().take(4).enumerate().map(
                                            |(idx, rc)| {
                                                let tref = rc.table_ref.clone();
                                                let schema_tag = if rc.table_ref.is_external {
                                                    rc.table_ref.catalog.clone()
                                                } else if rc.table_ref.schema == "main" {
                                                    "默认分区".to_string()
                                                } else {
                                                    rc.table_ref.schema.clone()
                                                };
                                                let cols_preview: String = rc
                                                    .preview_headers
                                                    .iter()
                                                    .take(3)
                                                    .cloned()
                                                    .collect::<Vec<_>>()
                                                    .join(" · ");
                                                let icon_tint = if rc.has_secret_columns {
                                                    pal.amber_warn
                                                } else if rc.table_ref.is_view {
                                                    pal.pulse
                                                } else {
                                                    pal.accent
                                                };
                                                div()
                                                    .id(("recent-card", idx))
                                                    .cursor_pointer()
                                                    .flex_1()
                                                    .min_w(px(200.0))
                                                    .max_w(px(340.0))
                                                    .relative()
                                                    .overflow_hidden()
                                                    .px(px(14.0))
                                                    .py(px(11.0))
                                                    .rounded(px(12.0))
                                                    .bg(pal.glass_panel)
                                                    .border_1()
                                                    .border_color(pal.glass_border)
                                                    .shadow(pal.card_shadow())
                                                    .hover(|s| {
                                                        s.border_color(pal.accent_border)
                                                            .bg(pal.surface_hover)
                                                            .shadow(pal.card_hover_shadow())
                                                    })
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(6.5))
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation()
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.open_table_from_folio(
                                                                tref.clone(),
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    // 顶部细微光谱高光丝
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .top_0()
                                                            .left_0()
                                                            .right_0()
                                                            .h(px(1.5))
                                                            .bg(icon_tint.opacity(0.45)),
                                                    )
                                                    // 首行：精工图标 + 醒目清晰表名 + 涉密微盾
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(8.5))
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .size(px(24.0))
                                                                            .rounded(px(6.5))
                                                                            .bg(icon_tint
                                                                                .opacity(0.14))
                                                                            .border_1()
                                                                            .border_color(
                                                                                icon_tint
                                                                                    .opacity(0.32),
                                                                            )
                                                                            .flex()
                                                                            .items_center()
                                                                            .justify_center()
                                                                            .child(vec_icon(
                                                                                if rc.table_ref
                                                                                    .is_view
                                                                                {
                                                                                    IconName::Eye
                                                                                } else {
                                                                                    IconName::Table2
                                                                                },
                                                                                13.0,
                                                                                icon_tint,
                                                                            )),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .overflow_hidden()
                                                                            .whitespace_nowrap()
                                                                            .text_ellipsis()
                                                                            .text_size(ts.title_md)
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                pal.ink_primary,
                                                                            )
                                                                            .child(
                                                                                rc.table_ref.name,
                                                                            ),
                                                                    ),
                                                            )
                                                            .when(rc.has_secret_columns, |d| {
                                                                d.child(vec_icon(
                                                                    IconName::Shield,
                                                                    12.0,
                                                                    pal.amber_warn,
                                                                ))
                                                            }),
                                                    )
                                                    // 次行：行列规模 + 分区 + 关键字段速览
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .font_features(tabular_nums())
                                                                    .text_size(ts.micro)
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(pal.ink_secondary)
                                                                    .child(format!(
                                                                        "{} · {} 列",
                                                                        format_cn_rows(
                                                                            rc.row_count
                                                                        ),
                                                                        rc.column_count
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_right()
                                                                    .text_size(px(10.5))
                                                                    .text_color(pal.ink_faint)
                                                                    .child(if cols_preview.is_empty()
                                                                    {
                                                                        schema_tag
                                                                    } else {
                                                                        cols_preview
                                                                    }),
                                                            ),
                                                    )
                                            },
                                        )),
                                ),
                        )
                    })
                    // 主列表分栏眉
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_secondary)
                                    .child(section_title),
                            )
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child(if search_kw.is_empty() {
                                        format!("{} 张", visible_len)
                                    } else {
                                        format!("匹配 {} / {} 张", visible_len, total_tables)
                                    }),
                            )
                            .child(div().flex_1().h(px(1.0)).bg(pal.hairline)),
                    ),
            )
            // 虚拟化主体展厅区（120 FPS，支持百表/千表瞬切名录/样本/卡片）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .px(px(44.0))
                    .child(if visible_len == 0 {
                        div()
                            .w_full()
                            .py(px(52.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(IconName::Search, 24.0, pal.ink_faint))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .text_color(pal.ink_muted)
                                    .child("未找到符合筛选条件的数据表"),
                            )
                            .into_any_element()
                    } else {
                        uniform_list(
                            "folio-virtual-catalog",
                            total_vrows,
                            cx.processor(move |this, range: Range<usize>, _win, cx| {
                                let cards = cards_for_vlist.clone();
                                range
                                    .map(|row_idx| {
                                        if row_idx >= data_rows {
                                            return div()
                                                .w_full()
                                                .h(px(row_h_px))
                                                .into_any_element();
                                        }
                                        let start = row_idx * cols_per_row;
                                        match view_mode {
                                            FolioViewMode::CompactIndex => {
                                                let mut row_items: Vec<AnyElement> =
                                                    Vec::with_capacity(cols_per_row);
                                                for offset in 0..cols_per_row {
                                                    let idx = start + offset;
                                                    if let Some(card) = cards.get(idx) {
                                                        row_items.push(
                                                            this.render_table_compact_index(
                                                                "cat",
                                                                idx,
                                                                card.clone(),
                                                                pal,
                                                                ts,
                                                                cx,
                                                            )
                                                            .into_any_element(),
                                                        );
                                                    } else {
                                                        row_items.push(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .into_any_element(),
                                                        );
                                                    }
                                                }
                                                div()
                                                    .w_full()
                                                    .h(px(row_h_px))
                                                    .pb(px(10.0))
                                                    .pr(px(12.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(10.0))
                                                    .children(row_items)
                                                    .into_any_element()
                                            }
                                            FolioViewMode::SampleStrip => {
                                                let card = cards[start].clone();
                                                div()
                                                    .w_full()
                                                    .h(px(row_h_px))
                                                    .pb(px(12.0))
                                                    .pr(px(12.0))
                                                    .child(this.render_table_sample_strip(
                                                        "cat", start, card, pal, ts, cx,
                                                    ))
                                                    .into_any_element()
                                            }
                                            FolioViewMode::MatrixCard => {
                                                let mut row_items: Vec<AnyElement> =
                                                    Vec::with_capacity(cols_per_row);
                                                for offset in 0..cols_per_row {
                                                    let idx = start + offset;
                                                    if let Some(card) = cards.get(idx) {
                                                        row_items.push(
                                                            this.render_table_matrix_card(
                                                                "cat",
                                                                idx,
                                                                card.clone(),
                                                                pal,
                                                                ts,
                                                                cx,
                                                            )
                                                            .into_any_element(),
                                                        );
                                                    } else {
                                                        row_items.push(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .into_any_element(),
                                                        );
                                                    }
                                                }
                                                div()
                                                    .w_full()
                                                    .h(px(row_h_px))
                                                    .pb(px(16.0))
                                                    .pr(px(12.0))
                                                    .flex()
                                                    .items_stretch()
                                                    .gap(px(16.0))
                                                    .children(row_items)
                                                    .into_any_element()
                                            }
                                        }
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.folio_list_scroll_handle)
                        .size_full()
                        .into_any_element()
                    })
                    .when(visible_len > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .right(px(6.0))
                                .bottom(px(12.0))
                                .w(px(10.0))
                                .child(
                                    Scrollbar::vertical(&self.folio_list_scroll_handle)
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always)
                                        .max_fps(120),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_view_mode_switcher(
        &self,
        current: FolioViewMode,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let modes = [
            (FolioViewMode::CompactIndex, IconName::List, "名录"),
            (FolioViewMode::SampleStrip, IconName::Rows3, "样本"),
            (FolioViewMode::MatrixCard, IconName::LayoutGrid, "卡片"),
        ];
        div()
            .p(px(2.5))
            .rounded(px(8.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(modes.into_iter().enumerate().map(|(i, (mode, icon, label))| {
                let active = current == mode;
                div()
                    .id(("folio-view-mode", i))
                    .cursor_pointer()
                    .px(px(9.5))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .when(active, |d| {
                        d.bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent)
                    })
                    .when(!active, |d| {
                        d.border_1()
                            .border_color(gpui_kit::transparent_black())
                            .text_color(pal.ink_muted)
                            .hover(|s| s.bg(pal.surface_subtle).text_color(pal.ink_primary))
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(ts.micro)
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.folio_list_scroll_handle
                            .scroll_to_item(0, ScrollStrategy::Top);
                        this.apply_action(
                            WorkbenchAction::SetFolioViewMode(mode),
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(vec_icon(
                        icon,
                        12.0,
                        if active { pal.accent } else { pal.ink_muted },
                    ))
                    .child(label)
            }))
    }

    /// 形态一：极简高密度矩阵名录（单一表名）
    fn render_table_compact_index(
        &self,
        ns: &'static str,
        idx: usize,
        card: FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target_ref = card.table_ref.clone();
        let ctx_ref = card.table_ref.clone();
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let view_entity = cx.entity();

        let bar_color = if card.has_secret_columns {
            pal.amber_warn
        } else if is_view {
            pal.pulse
        } else {
            pal.accent
        };

        div()
            .id((SharedString::from(format!("tbl-idx-{}", ns)), idx))
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .h(px(44.0))
            .rounded(px(9.5))
            .bg(pal.glass_panel)
            .border_1()
            .border_color(pal.glass_border)
            .hover(|s| {
                s.border_color(pal.accent_border)
                    .bg(pal.surface_hover)
                    .shadow(pal.card_hover_shadow())
            })
            .overflow_hidden()
            .flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_from_folio(target_ref.clone(), window, cx);
            }))
            .context_menu(move |menu, win, cx| {
                Self::build_table_context_menu(
                    menu,
                    view_entity.clone(),
                    ctx_ref.clone(),
                    is_ext,
                    win,
                    cx,
                )
            })
            .child(div().w(px(2.5)).h_full().bg(bar_color).flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(vec_icon(
                                if is_view {
                                    IconName::Eye
                                } else {
                                    IconName::Table2
                                },
                                13.0,
                                if is_view { pal.pulse } else { pal.ink_muted },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(card.table_ref.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_faint)
                            .child(format_cn_table_rows(card.row_count, card.table_ref.is_view)),
                    ),
            )
    }

    /// 形态二：表名 + 表头 + 3 行真实示例数据（全中文标注）
    fn render_table_sample_strip(
        &self,
        ns: &'static str,
        idx: usize,
        card: FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target_ref = card.table_ref.clone();
        let ctx_ref = card.table_ref.clone();
        let delete_ref = card.table_ref.clone();
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let view_entity = cx.entity();

        let shown_cols = card.preview_headers.len().min(6);
        let extra_cols = card.column_count.saturating_sub(shown_cols);
        let schema_tag = if is_ext {
            Some(card.table_ref.catalog.clone())
        } else if card.table_ref.schema != "main" {
            Some(card.table_ref.schema.clone())
        } else {
            None
        };

        div()
            .id((SharedString::from(format!("tbl-strip-{}", ns)), idx))
            .cursor_pointer()
            .w_full()
            .h(px(142.0))
            .rounded(px(11.0))
            .bg(pal.surface)
            .shadow(pal.card_shadow())
            .border_1()
            .border_color(pal.border)
            .hover(|s| {
                s.border_color(pal.accent_border)
                    .shadow(pal.card_hover_shadow())
            })
            .overflow_hidden()
            .flex()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_from_folio(target_ref.clone(), window, cx);
            }))
            .context_menu(move |menu, win, cx| {
                Self::build_table_context_menu(
                    menu,
                    view_entity.clone(),
                    ctx_ref.clone(),
                    is_ext,
                    win,
                    cx,
                )
            })
            .child(
                div()
                    .w(px(228.0))
                    .flex_shrink_0()
                    .p(px(14.0))
                    .bg(pal.surface_elevated)
                    .border_r_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.5))
                                            .child(vec_icon(
                                                if is_view {
                                                    IconName::Eye
                                                } else {
                                                    IconName::Table2
                                                },
                                                14.0,
                                                if is_view { pal.pulse } else { pal.accent },
                                            ))
                                            .when_some(schema_tag, |d, sc| {
                                                d.child(
                                                    div()
                                                        .px(px(5.5))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.surface_subtle)
                                                        .text_size(px(10.0))
                                                        .text_color(pal.ink_muted)
                                                        .child(sc),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(card.has_secret_columns, |d| {
                                                d.child(vec_icon(
                                                    IconName::LockKeyhole,
                                                    11.5,
                                                    pal.amber_warn,
                                                ))
                                            })
                                            .when(!is_ext, |d| {
                                                d.child(
                                                    div()
                                                        .id((
                                                            SharedString::from(format!(
                                                                "strip-del-{}",
                                                                ns
                                                            )),
                                                            idx,
                                                        ))
                                                        .cursor_pointer()
                                                        .p(px(3.0))
                                                        .rounded(px(4.5))
                                                        .hover(|s| {
                                                            s.bg(pal.cinnabar_soft)
                                                                .text_color(pal.cinnabar_danger)
                                                        })
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, win, cx| {
                                                                cx.stop_propagation();
                                                                this.apply_action(
                                                                    WorkbenchAction::SoftDeleteTable {
                                                                        table: delete_ref.clone(),
                                                                    },
                                                                    "用户",
                                                                    win,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(vec_icon(
                                                            IconName::Trash,
                                                            11.5,
                                                            pal.ink_faint,
                                                        )),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.title_md)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(card.table_ref.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(format!(
                                "{} · {} 列",
                                format_cn_table_rows(card.row_count, is_view),
                                card.column_count
                            ))
                            .when(extra_cols > 0, |d| {
                                d.child(
                                    div()
                                        .text_color(pal.accent)
                                        .child(format!("余 {} 列", extra_cols)),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(30.0))
                            .w_full()
                            .bg(pal.surface_subtle)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .children((0..shown_cols).map(|c_i| {
                                let hdr = card
                                    .preview_headers
                                    .get(c_i)
                                    .cloned()
                                    .unwrap_or_default();
                                let ty = card
                                    .preview_types
                                    .get(c_i)
                                    .cloned()
                                    .unwrap_or_else(|| "文本".into());
                                let is_num = card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec = card.preview_secret.get(c_i).copied().unwrap_or(false);

                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .px(px(10.0))
                                    .when(c_i + 1 < shown_cols, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .overflow_hidden()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if is_sec {
                                                pal.amber_warn
                                            } else {
                                                pal.ink_primary
                                            })
                                            .child(hdr),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(9.5))
                                            .text_color(if is_num {
                                                pal.accent
                                            } else {
                                                pal.ink_faint
                                            })
                                            .child(ty),
                                    )
                            })),
                    )
                    .children((0..3usize).map(|r_i| {
                        let row_opt = card.preview_rows.get(r_i);
                        div()
                            .h(px(28.0))
                            .w_full()
                            .when(r_i < 2, |d| d.border_b_1().border_color(pal.hairline))
                            .bg(if r_i % 2 == 1 {
                                pal.grid().zebra
                            } else {
                                pal.surface
                            })
                            .flex()
                            .items_center()
                            .children((0..shown_cols).map(|c_i| {
                                let cell = row_opt
                                    .and_then(|r| r.get(c_i))
                                    .cloned()
                                    .unwrap_or_else(|| "—".into());
                                let is_num = card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec = card.preview_secret.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .px(px(10.0))
                                    .when(c_i + 1 < shown_cols, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .when(is_num, |d| {
                                        d.justify_end().font_features(tabular_nums())
                                    })
                                    .child(if is_sec && cell != "—" {
                                        div()
                                            .px(px(5.0))
                                            .py(px(0.5))
                                            .rounded(px(4.0))
                                            .bg(pal.amber_soft)
                                            .text_size(ts.micro)
                                            .text_color(pal.amber_warn)
                                            .child(cell)
                                            .into_any_element()
                                    } else {
                                        div()
                                            .overflow_hidden()
                                            .text_size(ts.micro)
                                            .text_color(if row_opt.is_some() {
                                                pal.ink_secondary
                                            } else {
                                                pal.ink_faint
                                            })
                                            .child(cell)
                                            .into_any_element()
                                    })
                            }))
                    })),
            )
    }

    /// 形态三：升级版建筑感矩阵卡片（全中文标注）
    fn render_table_matrix_card(
        &self,
        ns: &'static str,
        idx: usize,
        card: FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target_ref = card.table_ref.clone();
        let delete_ref = card.table_ref.clone();
        let ctx_ref = card.table_ref.clone();
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let view_entity = cx.entity();

        let card_cols = card.preview_headers.len().min(3);
        let total_c = (card.numeric_col_count + card.temporal_col_count + card.text_col_count).max(1);
        let num_ratio = (card.numeric_col_count as f32) / (total_c as f32);
        let temp_ratio = (card.temporal_col_count as f32) / (total_c as f32);
        let text_ratio = (card.text_col_count as f32) / (total_c as f32);

        let schema_note = if is_ext {
            card.table_ref.catalog.clone()
        } else if card.table_ref.schema == "main" {
            String::new()
        } else {
            card.table_ref.schema.clone()
        };

        div()
            .id((SharedString::from(format!("tbl-card-{}", ns)), idx))
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .h(px(214.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .shadow(pal.card_shadow())
            .border_1()
            .border_color(pal.border)
            .hover(|s| {
                s.border_color(pal.accent_border)
                    .shadow(pal.card_hover_shadow())
            })
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_from_folio(target_ref.clone(), window, cx);
            }))
            .context_menu(move |menu, win, cx| {
                Self::build_table_context_menu(
                    menu,
                    view_entity.clone(),
                    ctx_ref.clone(),
                    is_ext,
                    win,
                    cx,
                )
            })
            .child(div().w_full().h(px(1.0)).bg(pal.specular_top))
            .child(
                div()
                    .h(px(118.0))
                    .w_full()
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(28.0))
                            .w_full()
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .children((0..card_cols).map(|c_i| {
                                let h = card.preview_headers[c_i].clone();
                                let is_num = card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec = card.preview_secret.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .px(px(9.0))
                                    .when(c_i + 1 < card_cols, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .when(is_num, |d| d.justify_end())
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_sec {
                                        pal.amber_warn
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .child(h)
                            })),
                    )
                    .children((0..3usize).map(|r_i| {
                        let row_opt = card.preview_rows.get(r_i);
                        div()
                            .h(px(29.0))
                            .w_full()
                            .when(r_i < 2, |d| d.border_b_1().border_color(pal.hairline))
                            .bg(if r_i % 2 == 0 {
                                pal.surface
                            } else {
                                pal.surface_subtle
                            })
                            .flex()
                            .items_center()
                            .children((0..card_cols).map(|c_i| {
                                let cell = row_opt
                                    .and_then(|r| r.get(c_i))
                                    .cloned()
                                    .unwrap_or_else(|| "—".into());
                                let is_num = card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec = card.preview_secret.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .px(px(9.0))
                                    .when(c_i + 1 < card_cols, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .when(is_num, |d| {
                                        d.justify_end().font_features(tabular_nums())
                                    })
                                    .child(if is_sec && cell != "—" {
                                        div()
                                            .px(px(4.5))
                                            .py(px(0.5))
                                            .rounded(px(4.0))
                                            .bg(pal.amber_soft)
                                            .text_size(ts.micro)
                                            .text_color(pal.amber_warn)
                                            .child(cell)
                                            .into_any_element()
                                    } else {
                                        div()
                                            .overflow_hidden()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .child(cell)
                                            .into_any_element()
                                    })
                            }))
                    })),
            )
            .child(
                div()
                    .w_full()
                    .h(px(2.5))
                    .flex()
                    .when(num_ratio > 0.0, |d| {
                        d.child(div().h_full().w(relative(num_ratio)).bg(pal.accent))
                    })
                    .when(temp_ratio > 0.0, |d| {
                        d.child(div().h_full().w(relative(temp_ratio)).bg(pal.pulse))
                    })
                    .when(text_ratio > 0.0, |d| {
                        d.child(div().h_full().w(relative(text_ratio)).bg(pal.ink_faint))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .px(px(14.0))
                    .py(px(11.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(vec_icon(
                                        if is_view {
                                            IconName::Eye
                                        } else {
                                            IconName::Table2
                                        },
                                        14.0,
                                        if is_view { pal.pulse } else { pal.accent },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(card.table_ref.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when(card.has_secret_columns, |d| {
                                        d.child(
                                            div()
                                                .px(px(5.5))
                                                .py(px(1.5))
                                                .rounded(px(4.5))
                                                .bg(pal.amber_soft)
                                                .flex()
                                                .items_center()
                                                .gap(px(3.0))
                                                .text_size(px(10.0))
                                                .text_color(pal.amber_warn)
                                                .child(vec_icon(
                                                    IconName::LockKeyhole,
                                                    9.5,
                                                    pal.amber_warn,
                                                ))
                                                .child("涉密"),
                                        )
                                    })
                                    .when(!is_ext, |d| {
                                        d.child(
                                            div()
                                                .id((
                                                    SharedString::from(format!("card-del-{}", ns)),
                                                    idx,
                                                ))
                                                .cursor_pointer()
                                                .p(px(3.5))
                                                .rounded(px(5.0))
                                                .hover(|s| {
                                                    s.bg(pal.cinnabar_soft)
                                                        .text_color(pal.cinnabar_danger)
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    cx.stop_propagation();
                                                    this.apply_action(
                                                        WorkbenchAction::SoftDeleteTable {
                                                            table: delete_ref.clone(),
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::Trash,
                                                    12.0,
                                                    pal.ink_faint,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(format!(
                                "{} · {} 列",
                                format_cn_table_rows(card.row_count, is_view),
                                card.column_count
                            ))
                            .when(!schema_note.is_empty(), |d| {
                                d.child(
                                    div()
                                        .overflow_hidden()
                                        .text_color(pal.ink_faint)
                                        .child(schema_note),
                                )
                            }),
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

    pub(crate) fn build_table_context_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        view_entity: Entity<Self>,
        ctx_ref: aurry_proto::TableRef,
        is_ext: bool,
        _win: &mut Window,
        _cx: &mut App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let v1 = view_entity.clone();
        let r1 = ctx_ref.clone();
        let v2 = view_entity.clone();
        let r2 = ctx_ref.clone();
        let v3 = view_entity.clone();
        let r3 = ctx_ref.clone();
        let v_exp_xlsx = view_entity.clone();
        let r_exp_xlsx = ctx_ref.clone();
        let v_exp_csv = view_entity.clone();
        let r_exp_csv = ctx_ref.clone();
        let v4 = view_entity.clone();
        let r4 = ctx_ref.clone();

        let m = menu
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
                PopupMenuItem::new("打开并展开 SQL 编辑器")
                    .icon(IconName::CodeXml)
                    .on_click(move |_, win, cx| {
                        let tbl = r2.clone();
                        v2.update(cx, |this, cx| {
                            this.sheet.sql_pane_open = true;
                            this.open_table_from_folio(tbl, win, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("复制表名")
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        let name = r3.name.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                        v3.update(cx, |this, cx| {
                            this.show_ephemeral_toast(format!("已复制表名「{}」", name), cx);
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("导出为 Excel (.xlsx)")
                    .icon(IconName::FileSpreadsheet)
                    .on_click(move |_, win, cx| {
                        let sql = format!("SELECT * FROM {}", r_exp_xlsx.qualified_sql());
                        let stem = r_exp_xlsx.name.clone();
                        v_exp_xlsx.update(cx, |this, cx| {
                            this.pick_and_export_query(sql, stem, ExportFormat::Xlsx, false, win, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("导出为 CSV (.csv)")
                    .icon(IconName::FileText)
                    .on_click(move |_, win, cx| {
                        let sql = format!("SELECT * FROM {}", r_exp_csv.qualified_sql());
                        let stem = r_exp_csv.name.clone();
                        v_exp_csv.update(cx, |this, cx| {
                            this.pick_and_export_query(sql, stem, ExportFormat::Csv, false, win, cx);
                        });
                    }),
            );

        if !is_ext {
            m.separator().item(
                PopupMenuItem::new("移除此表")
                    .icon(IconName::Trash)
                    .danger()
                    .on_click(move |_, win, cx| {
                        let tbl = r4.clone();
                        v4.update(cx, |this, cx| {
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

    /// 鲜活克制的首页入场画布：去掉 AURRY 4.0 标牌，浮现随时间流转的中文问候 + 动态 ASCII 锦鲤池塘（轻点水面可投喂）
    fn render_empty_entry_canvas(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recents = self.snapshot.recent_user_dbs.clone();
        let pond_on = self.snapshot.settings.ambient_pond_enabled;
        let greeting = greeting_for_now();
        let date_label = cn_date_weekday_label();
        let ret_len = px(20.0);

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            // 全屏活水动态 ASCII 锦鲤池塘背景（独立实体零外层重绘）
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.56,
                    cx,
                ))
            })
            // 点击空白水面泛起波纹并撒下饵料颗粒
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.snapshot.settings.ambient_pond_enabled {
                        let x = f32::from(ev.position.x);
                        let y = (f32::from(ev.position.y) - 42.0).max(0.0);
                        this.pond.lock().feed_at(x, y);
                        cx.notify();
                    }
                }),
            )
            // 四角极细建筑取景角标
            .child(
                div()
                    .absolute()
                    .top(px(26.0))
                    .left(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .top(px(26.0))
                    .right(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(92.0))
                    .left(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(92.0))
                    .right(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .size_full()
                    .pb(px(96.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(700.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(26.0))
                            // 时段问候语（随早/午/晚动态变化，让软件鲜活有温度）
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_muted)
                                            .child(date_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(36.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(greeting),
                                    ),
                            )
                            // 四枚克制大气的全中文入口卡（含纯 Rust 离线表格导入）
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(self.render_entry_command_btn(
                                        "entry-import-files",
                                        IconName::ArrowDownToLine,
                                        "导入表格",
                                        "Excel / WPS .et / CSV",
                                        true,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_import_files(win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-open-db",
                                        IconName::FolderOpen,
                                        "打开数据库",
                                        "选择本地 .duckdb",
                                        false,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_open_user_db(false, win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-new-db",
                                        IconName::DatabasePlus,
                                        "新建数据库",
                                        "创建持久工作库",
                                        false,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_open_user_db(true, win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-demo-data",
                                        IconName::Sparkles,
                                        "示例数据",
                                        "3 张表 · 1.28 万行",
                                        false,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SeedSampleAuditWorkspace,
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("拖入 Excel / CSV / Parquet / JSON / ZIP 或 .duckdb 至此即可直接展开"),
                                    )
                                    .child(
                                        div()
                                            .id("entry-paste-table")
                                            .cursor_pointer()
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded_full()
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .hover(|s| {
                                                s.border_color(pal.accent_border)
                                                    .text_color(pal.accent)
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(4.5))
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.import_from_clipboard(win, cx);
                                            }))
                                            .child(vec_icon(
                                                IconName::ClipboardPaste,
                                                11.0,
                                                pal.accent,
                                            ))
                                            .child("粘贴剪贴板建表"),
                                    ),
                            )
                            // 最近打开的用户库速达轨
                            .when(!recents.is_empty(), |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .pt(px(6.0))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(div().flex_1().h(px(1.0)).bg(pal.hairline))
                                                .child(
                                                    div()
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_faint)
                                                        .child("最近打开的数据库"),
                                                )
                                                .child(div().flex_1().h(px(1.0)).bg(pal.hairline)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .justify_center()
                                                .gap(px(8.0))
                                                .children(recents.into_iter().enumerate().map(
                                                    |(i, item)| {
                                                        let p: PathBuf = item.path.clone();
                                                        let warm_ts =
                                                            format_warm_time(item.last_opened_ts);
                                                        div()
                                                            .id(("recent-db-bookmark", i))
                                                            .cursor_pointer()
                                                            .px(px(12.0))
                                                            .py(px(7.0))
                                                            .rounded(px(8.0))
                                                            .bg(pal.glass_hud)
                                                            .border_1()
                                                            .border_color(pal.border)
                                                            .hover(|s| {
                                                                s.border_color(pal.accent_border)
                                                                    .bg(pal.surface_hover)
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.apply_action(
                                                                        WorkbenchAction::OpenUserDatabase {
                                                                            path: p.clone(),
                                                                            create: false,
                                                                        },
                                                                        "用户",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Database,
                                                                12.5,
                                                                pal.jade_ok,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_size(ts.caption)
                                                                    .text_color(pal.ink_primary)
                                                                    .child(item.name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(ts.micro)
                                                                    .text_color(pal.ink_faint)
                                                                    .child(warm_ts),
                                                            )
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_entry_command_btn(
        &self,
        id: &'static str,
        icon: IconName,
        title: &'static str,
        subtitle: &'static str,
        accented: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .px(px(16.0))
            .py(px(14.0))
            .rounded(px(11.0))
            .bg(if accented {
                pal.accent_soft
            } else {
                pal.glass_hud
            })
            .shadow(pal.card_shadow())
            .border_1()
            .border_color(if accented {
                pal.accent_border
            } else {
                pal.border
            })
            .hover(|s| {
                s.border_color(pal.accent)
                    .shadow(pal.card_hover_shadow())
                    .bg(if accented {
                        pal.accent_soft
                    } else {
                        pal.surface_hover
                    })
            })
            .flex()
            .flex_col()
            .gap(px(9.0))
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(vec_icon(
                        icon,
                        16.5,
                        if accented {
                            pal.accent
                        } else {
                            pal.ink_secondary
                        },
                    ))
                    .child(vec_icon(
                        IconName::ArrowUpRight,
                        13.0,
                        if accented { pal.accent } else { pal.ink_faint },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if accented {
                                pal.accent
                            } else {
                                pal.ink_primary
                            })
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(subtitle),
                    ),
            )
    }

}
