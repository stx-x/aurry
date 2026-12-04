//! 「星镜双境 · Spatial Folio Observatory」—— 外星级极简空间库表工作台
//!
//! 设计哲学：极少，但极精（Zero Toolbar Clutter · Full Identity · 0ms Field Atlas）
//! - 取消臃肿三态切换与卡片图标噪音：仅由「左境雕塑表名轨」与「右境全息标本观察舱」构成非对称悬浮双平面；
//! - 左境 120 FPS 虚拟化名录：完整 2 行表名 + 静默行列数字，零常驻按钮；单击瞬间映入右境，双击直入全屏数据表；
//! - 右境全息标本观察舱：巨幅不截断完整表名（点击即原地无框重命名）+ 实景样本切片 + 全量字段图谱（支持宽表快搜、单击复制列名与原地密级切换）。

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use aurry_proto::{FolioTableCard, SensitivityLevel, SheetColumn, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{
    cn_date_weekday_label, format_cn_table_rows, format_warm_time, greeting_for_now,
    matches_pinyin_text,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ascii_pond::render_ambient_pond_entity;
use crate::folio_inspector::{
    FolioSortMode, first_matching_column_name, format_full_table_tooltip, next_sensitivity_cycle,
};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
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
                                    Tooltip::new("批量导出数据表").build(window, cx)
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

    /// 「星镜双境 · Spatial Folio Observatory」主舞台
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

        let pond_on = self.should_render_pond();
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

        let mut filtered_vec: Vec<FolioTableCard> = self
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

        // 默认序下让最近打开的表自然靠前，不单独占据大片空间
        if self.folio.sort_mode == FolioSortMode::Default && !self.snapshot.recent_tables.is_empty()
        {
            let recents = &self.snapshot.recent_tables;
            filtered_vec.sort_by_key(|c| {
                recents
                    .iter()
                    .position(|r| r == &c.table_ref)
                    .unwrap_or(usize::MAX)
            });
        } else {
            self.folio.sort_mode.sort_cards(&mut filtered_vec);
        }

        let visible_cards: Arc<Vec<FolioTableCard>> = Arc::new(filtered_vec);
        let visible_len = visible_cards.len();

        // 确定右境全息标本观察舱聚焦的表（优先当前选中，否则自动落位首张可见表）
        let active_specimen: Option<FolioTableCard> = self
            .folio
            .selected_table
            .as_ref()
            .and_then(|sel| visible_cards.iter().find(|c| &c.table_ref == sel).cloned())
            .or_else(|| visible_cards.first().cloned());
        let active_specimen_ref = active_specimen.as_ref().map(|c| c.table_ref.clone());

        let all_active = self.selected_schema_filter.is_none();
        let cur_sort = self.folio.sort_mode;

        let schema_links: Vec<AnyElement> = if show_schema_tabs {
            self.snapshot
                .schemas
                .iter()
                .enumerate()
                .map(|(idx, sc)| {
                    let key = (sc.catalog.clone(), sc.name.clone());
                    let active = self.selected_schema_filter.as_ref() == Some(&key);
                    let title = sc.display_name();
                    let count = sc.table_count;
                    div()
                        .id(("f-horizon-sc", idx))
                        .cursor_pointer()
                        .relative()
                        .h(px(32.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(ts.caption)
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            pal.ink_primary
                        } else {
                            pal.ink_muted
                        })
                        .hover(|s| s.text_color(pal.ink_primary))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_schema_filter = Some(key.clone());
                            this.folio_list_scroll_handle
                                .scroll_to_item(0, ScrollStrategy::Top);
                            cx.notify();
                        }))
                        .when(sc.is_external, |d| {
                            d.child(vec_icon(IconName::Link2, 11.0, pal.accent))
                        })
                        .child(title)
                        .child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .text_color(if active { pal.accent } else { pal.ink_faint })
                                .child(format!("{}", count)),
                        )
                        .when(active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(2.0))
                                    .rounded_full()
                                    .bg(pal.accent),
                            )
                        })
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };

        let cards_for_rail = visible_cards.clone();
        let search_kw_rail = search_kw.clone();
        let active_ref_rail = active_specimen_ref.clone();
        let recent_set: Arc<std::collections::HashSet<TableRef>> =
            Arc::new(self.snapshot.recent_tables.iter().take(4).cloned().collect());

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            // 留白背景：独立 30 FPS 动态 ASCII 锦鲤池塘
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.26,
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
            // 1. 极静无框地平线顶轨（纯文字分区 + 通透拼音快搜 + 极简排序字标）
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(32.0))
                    .pt(px(14.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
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
                                    .items_center()
                                    .gap(px(16.0))
                                    .child(
                                        div()
                                            .id("f-horizon-all")
                                            .cursor_pointer()
                                            .relative()
                                            .h(px(32.0))
                                            .px(px(4.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(ts.caption)
                                            .font_weight(if all_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if all_active {
                                                pal.ink_primary
                                            } else {
                                                pal.ink_muted
                                            })
                                            .hover(|s| s.text_color(pal.ink_primary))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.selected_schema_filter = None;
                                                this.folio_list_scroll_handle
                                                    .scroll_to_item(0, ScrollStrategy::Top);
                                                cx.notify();
                                            }))
                                            .child("全部数据表")
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.5))
                                                    .text_color(if all_active {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_faint
                                                    })
                                                    .child(format!("{}", total_tables)),
                                            )
                                            .when(all_active, |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .bottom_0()
                                                        .left_0()
                                                        .right_0()
                                                        .h(px(2.0))
                                                        .rounded_full()
                                                        .bg(pal.accent),
                                                )
                                            }),
                                    )
                                    .children(schema_links),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .pb(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .when(total_tables >= 2, |el| {
                                        let match_hint = if search_kw.is_empty() {
                                            None
                                        } else {
                                            Some(format!("{}/{}", visible_len, total_tables))
                                        };
                                        el.child(
                                            div().w(px(236.0)).child(render_precision_search_box(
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
                                    .when(total_tables >= 2, |el| {
                                        el.child(
                                            div()
                                                .id("folio-sort-minimal")
                                                .cursor_pointer()
                                                .px(px(6.0))
                                                .py(px(4.0))
                                                .rounded(px(6.0))
                                                .hover(|s| {
                                                    s.bg(pal.surface_subtle)
                                                        .text_color(pal.ink_primary)
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .text_size(ts.micro)
                                                .text_color(if cur_sort != FolioSortMode::Default {
                                                    pal.accent
                                                } else {
                                                    pal.ink_muted
                                                })
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("切换名录排序：默认序 → 按表名 → 按行数")
                                                        .build(w, cx)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.folio.sort_mode =
                                                        this.folio.sort_mode.cycle_next();
                                                    this.folio_list_scroll_handle
                                                        .scroll_to_item(0, ScrollStrategy::Top);
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    IconName::ArrowUpDown,
                                                    11.0,
                                                    if cur_sort != FolioSortMode::Default {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                ))
                                                .child(cur_sort.label_cn()),
                                        )
                                    }),
                            ),
                    )
                    .when_some(
                        self.render_shadow_stage_review_bar("folio", pal, ts, cx),
                        |el, bar| el.child(bar),
                    ),
            )
            // 2. 非对称悬浮双境空间（左境 336px 雕塑名录轨 + 右境全息标本观察舱；底部留白 90px 优雅避让悬浮指令舱）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(32.0))
                    .pt(px(4.0))
                    .pb(px(90.0))
                    .flex()
                    .items_stretch()
                    .gap(px(20.0))
                    // 左境：雕塑名录玻璃轨（120 FPS 虚拟化，零按钮噪音）
                    .child(
                        div()
                            .w(px(336.0))
                            .flex_shrink_0()
                            .h_full()
                            .rounded(px(16.0))
                            .bg(pal.glass_panel)
                            .border_1()
                            .border_color(pal.glass_border)
                            .shadow(pal.card_shadow())
                            .overflow_hidden()
                            .relative()
                            .flex()
                            .flex_col()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(div().w_full().h(px(1.0)).bg(pal.specular_top))
                            .child(if visible_len == 0 {
                                div()
                                    .flex_1()
                                    .px(px(20.0))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(IconName::Search, 20.0, pal.ink_faint))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_muted)
                                            .child("未匹配到相关表名或字段"),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .relative()
                                    .py(px(8.0))
                                    .child(
                                        uniform_list(
                                            "folio-monolith-rail",
                                            visible_len,
                                            cx.processor(move |this, range: Range<usize>, _w, cx| {
                                                let cards = cards_for_rail.clone();
                                                let kw = search_kw_rail.as_str();
                                                let active_r = active_ref_rail.as_ref();
                                                let recents = recent_set.clone();
                                                range
                                                    .map(|idx| {
                                                        let card = cards[idx].clone();
                                                        let is_sel =
                                                            active_r == Some(&card.table_ref);
                                                        let is_recent =
                                                            recents.contains(&card.table_ref);
                                                        this.render_monolith_rail_row(
                                                            idx, card, kw, is_sel, is_recent, pal,
                                                            ts, cx,
                                                        )
                                                        .into_any_element()
                                                    })
                                                    .collect()
                                            }),
                                        )
                                        .track_scroll(&self.folio_list_scroll_handle)
                                        .size_full(),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(8.0))
                                            .right(px(3.0))
                                            .bottom(px(8.0))
                                            .w(px(8.0))
                                            .child(
                                                Scrollbar::vertical(&self.folio_list_scroll_handle)
                                                    .viewport_from_layout()
                                                    .mode(ScrollbarMode::Scrolling)
                                                    .max_fps(120),
                                            ),
                                    )
                                    .into_any_element()
                            }),
                    )
                    // 右境：全息标本观察舱（完整表名原地改名 + 实景数据标本 + 全量字段图谱）
                    .child(if let Some(card) = active_specimen {
                        self.render_specimen_observatory(&card, pal, ts, cx)
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .h_full()
                            .rounded(px(18.0))
                            .bg(pal.glass_panel_soft)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.body)
                            .text_color(pal.ink_faint)
                            .child("未找到符合筛选条件的数据表")
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }

    /// 左境单行极简雕塑表项（完整 2 行不截断表名 + 静默行列计数 + 唯一信号微点，零常驻按钮噪音）
    #[allow(clippy::too_many_arguments)]
    fn render_monolith_rail_row(
        &self,
        idx: usize,
        card: FolioTableCard,
        search_kw: &str,
        is_selected: bool,
        is_recent: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tref_click = card.table_ref.clone();
        let ctx_ref = card.table_ref.clone();
        let is_ext = card.table_ref.is_external;
        let is_view = card.table_ref.is_view;
        let col_hit = first_matching_column_name(&card, search_kw);
        let full_tip = format_full_table_tooltip(&card);
        let view_entity = cx.entity();

        let signal_dot: Option<Hsla> = if card.has_secret_columns {
            Some(pal.amber_warn)
        } else if is_view {
            Some(pal.pulse)
        } else if is_recent && is_selected {
            Some(pal.accent)
        } else {
            None
        };

        div()
            .w_full()
            .h(px(68.0))
            .px(px(8.0))
            .py(px(2.5))
            .child(
                div()
                    .id(("folio-rail-row", idx))
                    .cursor_pointer()
                    .relative()
                    .size_full()
                    .px(px(14.0))
                    .py(px(9.0))
                    .rounded(px(11.0))
                    .bg(if is_selected {
                        pal.accent_soft
                    } else {
                        Hsla::transparent_black()
                    })
                    .border_1()
                    .border_color(if is_selected {
                        pal.accent_border
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| {
                        if is_selected {
                            s
                        } else {
                            s.bg(pal.surface_hover)
                        }
                    })
                    .tooltip(move |w, cx| Tooltip::new(full_tip.clone()).build(w, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                this.open_table_from_folio(tref_click.clone(), win, cx);
                            } else {
                                this.select_folio_specimen(tref_click.clone(), win, cx);
                            }
                        }),
                    )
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
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(3.0))
                    // 左侧微光选中细丝（静默建筑质感）
                    .when(is_selected, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(3.5))
                                .top(px(14.0))
                                .bottom(px(14.0))
                                .w(px(2.5))
                                .rounded_full()
                                .bg(pal.accent),
                        )
                    })
                    // 完整 2 行自然折行表名
                    .child(
                        div()
                            .w_full()
                            .max_h(px(34.0))
                            .overflow_hidden()
                            .line_height(relative(1.28))
                            .text_size(ts.body)
                            .font_weight(if is_selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if is_selected {
                                pal.ink_primary
                            } else {
                                pal.ink_secondary
                            })
                            .child(card.table_ref.name.clone()),
                    )
                    // 静默底层遥测微行
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when_some(signal_dot, |d, dot| {
                                        d.child(div().size(px(5.0)).rounded_full().bg(dot))
                                    })
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(10.5))
                                            .text_color(if is_selected {
                                                pal.ink_secondary
                                            } else {
                                                pal.ink_faint
                                            })
                                            .child(format!(
                                                "{} · {}列",
                                                format_cn_table_rows(card.row_count, is_view),
                                                card.column_count
                                            )),
                                    ),
                            )
                            .when_some(col_hit, |d, cm| {
                                d.child(
                                    div()
                                        .max_w(px(110.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(10.0))
                                        .text_color(pal.accent)
                                        .child(format!("含列:{}", cm)),
                                )
                            }),
                    ),
            )
    }

    /// 右境「全息标本观察舱」：巨幅不截断完整表名（原地无框改名）+ 实景数据标本切片 + 全量字段图谱
    fn render_specimen_observatory(
        &self,
        card: &FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let is_renaming = self.folio.renaming_table.as_ref() == Some(&card.table_ref);
        let tref_open = card.table_ref.clone();
        let tref_rn = card.table_ref.clone();
        let tref_exp = card.table_ref.clone();

        let signal_tint = if card.has_secret_columns {
            pal.amber_warn
        } else if is_view {
            pal.pulse
        } else {
            pal.accent
        };

        let scope_cn = if is_ext {
            format!("外联 · {}.{}", card.table_ref.catalog, card.table_ref.schema)
        } else if card.table_ref.schema == "main" {
            "默认分区".to_string()
        } else {
            format!("分区 · {}", card.table_ref.schema)
        };
        let kind_cn = if is_ext {
            "只读外联表"
        } else if is_view {
            "SQL 视图"
        } else {
            "物理表"
        };

        let all_cols: Vec<SheetColumn> = if !card.columns.is_empty() {
            card.columns.clone()
        } else {
            card.preview_headers
                .iter()
                .enumerate()
                .map(|(i, h)| SheetColumn {
                    name: h.clone(),
                    data_type: card
                        .preview_types
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| "VARCHAR".into()),
                    is_numeric: card.preview_numeric.get(i).copied().unwrap_or(false),
                    sensitivity: if card.preview_secret.get(i).copied().unwrap_or(false) {
                        SensitivityLevel::Secret
                    } else {
                        SensitivityLevel::Public
                    },
                })
                .collect()
        };

        let total_cols = all_cols.len();
        let num_cnt = all_cols.iter().filter(|c| c.is_numeric).count();
        let temp_cnt = all_cols
            .iter()
            .filter(|c| !c.is_numeric && c.is_temporal())
            .count();
        let text_cnt = total_cols.saturating_sub(num_cnt + temp_cnt);
        let denom = total_cols.max(1) as f32;

        let col_q = self
            .folio
            .col_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let filtered_cols: Vec<(usize, SheetColumn)> = all_cols
            .into_iter()
            .enumerate()
            .filter(|(_, c)| {
                col_q.is_empty()
                    || matches_pinyin_text(&c.name, &col_q)
                    || c.data_type.to_lowercase().contains(&col_q)
            })
            .collect();

        let shown_preview_cols = card.preview_headers.len().min(6);
        let preview_rows_cnt = card.preview_rows.len().min(4).max(1);

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(18.0))
            .bg(pal.glass_panel)
            .border_1()
            .border_color(pal.glass_border)
            .shadow(pal.glass_panel_shadow(Some(signal_tint)))
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // 顶部 1.5px 光学折射高光丝
            .child(
                div()
                    .w_full()
                    .h(px(1.5))
                    .flex_shrink_0()
                    .bg(signal_tint.opacity(0.65)),
            )
            // A. 编辑级身份头：永不截断的完整表名（轻点原地重命名）+ 唯一主行动按钮「进入数据表 ↗」
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(28.0))
                    .pt(px(22.0))
                    .pb(px(16.0))
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(20.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(if is_renaming {
                                self.render_inline_table_rename_editor(
                                    "spec-rn", false, pal, ts, cx,
                                )
                                .into_any_element()
                            } else {
                                div()
                                    .id("spec-title-rename-tap")
                                    .group("spec-title")
                                    .when(!is_ext, |d| d.cursor_pointer())
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(if is_ext {
                                            "外部只读表"
                                        } else {
                                            "点击表名原地重命名"
                                        })
                                        .build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        if !is_ext {
                                            this.begin_table_rename(tref_rn.clone(), win, cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(20.0))
                                            .line_height(relative(1.28))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(card.table_ref.name.clone()),
                                    )
                                    .when(!is_ext, |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .opacity(0.0)
                                                .group_hover("spec-title", |s| s.opacity(1.0))
                                                .p(px(4.0))
                                                .rounded(px(6.0))
                                                .bg(pal.surface_subtle)
                                                .child(vec_icon(
                                                    IconName::FilePenLine,
                                                    12.5,
                                                    pal.accent,
                                                )),
                                        )
                                    })
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(9.0))
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(format!("{}  ·  {}", kind_cn, scope_cn))
                                    .child("·")
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .text_color(pal.ink_secondary)
                                            .child(format!(
                                                "{}  ·  {} 列",
                                                format_cn_table_rows(card.row_count, is_view),
                                                card.column_count
                                            )),
                                    )
                                    .when(card.has_secret_columns, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.5))
                                                .py(px(1.5))
                                                .rounded_full()
                                                .bg(pal.amber_soft)
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.amber_warn)
                                                .child(vec_icon(
                                                    IconName::LockKeyhole,
                                                    9.5,
                                                    pal.amber_warn,
                                                ))
                                                .child("含涉密列"),
                                        )
                                    })
                                    .when_some(card.provenance.clone(), |d, prov| {
                                        d.child(
                                            div()
                                                .max_w(px(260.0))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_color(pal.ink_faint)
                                                .child(prov),
                                        )
                                    }),
                            ),
                    )
                    // 右侧极简行动锚点：仅 1 枚主行动胶囊「进入数据表 ↗」+ 1 枚静默导出微键
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("spec-export-btn")
                                    .cursor_pointer()
                                    .size(px(34.0))
                                    .rounded_full()
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.bg(pal.surface_hover).border_color(pal.jade_ok)
                                    })
                                    .tooltip(|w, cx| Tooltip::new("导出此表").build(w, cx))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.io.folio_export_selected.clear();
                                        this.io.folio_export_selected.insert(tref_exp.clone());
                                        this.io.export_inspected_table = Some(tref_exp.clone());
                                        this.open_export_staging_stage(win, cx);
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::ArrowUpFromLine, 14.0, pal.jade_ok)),
                            )
                            .child(
                                div()
                                    .id("spec-enter-sheet-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(16.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .shadow(pal.hud_glow_shadow(false))
                                    .hover(|s| s.opacity(0.92))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.open_table_from_folio(tref_open.clone(), win, cx);
                                    }))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .child("进入数据表")
                                    .child(vec_icon(
                                        IconName::ArrowUpRight,
                                        13.5,
                                        pal.accent_fg,
                                    )),
                            ),
                    ),
            )
            // B. 光学字段构成光谱细丝（2px）
            .child(
                div()
                    .w_full()
                    .h(px(2.0))
                    .flex_shrink_0()
                    .flex()
                    .when(num_cnt > 0, |d| {
                        d.child(
                            div()
                                .h_full()
                                .w(relative((num_cnt as f32) / denom))
                                .bg(pal.accent),
                        )
                    })
                    .when(temp_cnt > 0, |d| {
                        d.child(
                            div()
                                .h_full()
                                .w(relative((temp_cnt as f32) / denom))
                                .bg(pal.pulse),
                        )
                    })
                    .when(text_cnt > 0, |d| {
                        d.child(
                            div()
                                .h_full()
                                .w(relative((text_cnt as f32) / denom))
                                .bg(pal.border_strong),
                        )
                    }),
            )
            // C. 上半区：实景数据标本切片（前 6 列 × 前 4 行真实样本，博物馆级透视窗）
            .when(shown_preview_cols > 0, |el| {
                el.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .px(px(28.0))
                        .pt(px(16.0))
                        .pb(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(10.5))
                                .text_color(pal.ink_faint)
                                .child(if total_cols > shown_preview_cols {
                                    format!(
                                        "数据标本（预览前 {} / {} 列）",
                                        shown_preview_cols, total_cols
                                    )
                                } else {
                                    "数据标本".to_string()
                                })
                                .child(format!(
                                    "数值 {} · 时间 {} · 文本 {}",
                                    num_cnt, temp_cnt, text_cnt
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .rounded(px(11.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.hairline)
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .h(px(30.0))
                                        .w_full()
                                        .bg(pal.surface_subtle)
                                        .border_b_1()
                                        .border_color(pal.hairline)
                                        .flex()
                                        .items_center()
                                        .children((0..shown_preview_cols).map(|ci| {
                                            let hdr = card
                                                .preview_headers
                                                .get(ci)
                                                .cloned()
                                                .unwrap_or_default();
                                            let is_num = card
                                                .preview_numeric
                                                .get(ci)
                                                .copied()
                                                .unwrap_or(false);
                                            let is_sec = card
                                                .preview_secret
                                                .get(ci)
                                                .copied()
                                                .unwrap_or(false);
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .h_full()
                                                .px(px(10.0))
                                                .when(ci + 1 < shown_preview_cols, |d| {
                                                    d.border_r_1().border_color(pal.hairline)
                                                })
                                                .flex()
                                                .items_center()
                                                .when(is_num, |d| d.justify_end())
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(if is_sec {
                                                            pal.amber_warn
                                                        } else {
                                                            pal.ink_secondary
                                                        })
                                                        .child(hdr),
                                                )
                                        })),
                                )
                                .children((0..preview_rows_cnt).map(|ri| {
                                    let row_opt = card.preview_rows.get(ri);
                                    div()
                                        .h(px(29.0))
                                        .w_full()
                                        .when(ri + 1 < preview_rows_cnt, |d| {
                                            d.border_b_1().border_color(pal.hairline)
                                        })
                                        .bg(if ri % 2 == 1 {
                                            pal.grid().zebra
                                        } else {
                                            pal.surface
                                        })
                                        .flex()
                                        .items_center()
                                        .children((0..shown_preview_cols).map(|ci| {
                                            let cell = row_opt
                                                .and_then(|r| r.get(ci))
                                                .cloned()
                                                .unwrap_or_else(|| "—".into());
                                            let is_num = card
                                                .preview_numeric
                                                .get(ci)
                                                .copied()
                                                .unwrap_or(false);
                                            let is_sec = card
                                                .preview_secret
                                                .get(ci)
                                                .copied()
                                                .unwrap_or(false);
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .h_full()
                                                .px(px(10.0))
                                                .when(ci + 1 < shown_preview_cols, |d| {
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
                                                        .text_size(px(10.5))
                                                        .text_color(pal.amber_warn)
                                                        .child(cell)
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(px(11.0))
                                                        .text_color(if row_opt.is_some() {
                                                            pal.ink_primary
                                                        } else {
                                                            pal.ink_faint
                                                        })
                                                        .child(cell)
                                                        .into_any_element()
                                                })
                                        }))
                                })),
                        ),
                )
            })
            // D. 下半区：全量字段图谱（完整展开全部 N 列，单击复制列名，轻点密级原地切换）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(28.0))
                    .pb(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_secondary)
                                            .child(format!("全部字段 · {} 列", total_cols)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_faint)
                                            .child("点击列名复制 · 轻点密级切换保护"),
                                    ),
                            )
                            .when(total_cols > 8, |d| {
                                let hint = if col_q.is_empty() {
                                    None
                                } else {
                                    Some(format!("{}/{}", filtered_cols.len(), total_cols))
                                };
                                d.child(div().w(px(196.0)).child(render_precision_search_box(
                                    "spec-col-search",
                                    &self.folio.col_search_input,
                                    pal.accent,
                                    hint,
                                    pal,
                                    ts,
                                    cx,
                                )))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("spec-field-atlas-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(7.0))
                                    .children(filtered_cols.into_iter().map(|(ord, col)| {
                                        let col_copy = col.name.clone();
                                        let col_sens_name = col.name.clone();
                                        let tbl_sens = card.table_ref.clone();
                                        let next_s = next_sensitivity_cycle(col.sensitivity);
                                        let (ty_cn, ty_tint) = if col.is_numeric {
                                            ("数值", pal.accent)
                                        } else if col.is_temporal() {
                                            ("时间", pal.pulse)
                                        } else {
                                            ("文本", pal.ink_muted)
                                        };
                                        let (s_lbl, s_fg, s_bg) = match col.sensitivity {
                                            SensitivityLevel::Secret => {
                                                ("涉密", pal.amber_warn, pal.amber_soft)
                                            }
                                            SensitivityLevel::Sensitive => {
                                                ("敏感", pal.accent, pal.accent_soft)
                                            }
                                            SensitivityLevel::Public => {
                                                ("公开", pal.ink_faint, pal.surface_subtle)
                                            }
                                        };
                                        let raw_ty_tip = format!("{} · {}", col.name, col.data_type);

                                        div()
                                            .id(("spec-col-tile", ord))
                                            .cursor_pointer()
                                            .w(px(236.0))
                                            .h(px(34.0))
                                            .px(px(10.0))
                                            .rounded(px(8.5))
                                            .bg(pal.surface)
                                            .border_1()
                                            .border_color(if col.sensitivity
                                                == SensitivityLevel::Secret
                                            {
                                                pal.amber_warn.opacity(0.36)
                                            } else {
                                                pal.hairline
                                            })
                                            .hover(|s| {
                                                s.bg(pal.surface_hover)
                                                    .border_color(pal.accent_border)
                                            })
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(raw_ty_tip.clone()).build(w, cx)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    col_copy.clone(),
                                                ));
                                                this.show_ephemeral_toast(
                                                    format!("已复制列名「{}」", col_copy),
                                                    cx,
                                                );
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.5))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .font_family(mono_font_family())
                                                            .font_features(tabular_nums())
                                                            .text_size(px(9.5))
                                                            .text_color(pal.ink_faint)
                                                            .child(format!("{:02}", ord + 1)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.ink_primary)
                                                            .child(col.name),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(9.5))
                                                            .text_color(ty_tint)
                                                            .child(ty_cn),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("spec-col-sens", ord))
                                                            .cursor_pointer()
                                                            .px(px(5.5))
                                                            .py(px(1.0))
                                                            .rounded(px(4.0))
                                                            .bg(s_bg)
                                                            .hover(|s| s.opacity(0.82))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    cx.stop_propagation();
                                                                    if !is_ext {
                                                                        this.apply_action(
                                                                            WorkbenchAction::SetColumnSensitivity {
                                                                                table: tbl_sens.clone(),
                                                                                column: col_sens_name.clone(),
                                                                                level: next_s,
                                                                            },
                                                                            "用户",
                                                                            win,
                                                                            cx,
                                                                        );
                                                                    }
                                                                },
                                                            ))
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(s_fg)
                                                            .child(s_lbl),
                                                    ),
                                            )
                                    })),
                            ),
                    ),
            )
    }

    pub(crate) fn open_table_from_folio(
        &mut self,
        table_ref: aurry_proto::TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.folio.selected_table = Some(table_ref.clone());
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
        _win: &mut Window,
        _cx: &mut App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let v1 = view_entity.clone();
        let r1 = ctx_ref.clone();
        let v_rn = view_entity.clone();
        let r_rn = ctx_ref.clone();
        let v_cp = view_entity.clone();
        let r_cp = ctx_ref.clone();
        let v_exp = view_entity.clone();
        let r_exp = ctx_ref.clone();
        let v_del = view_entity;
        let r_del = ctx_ref;

        let mut m = menu.item(
            PopupMenuItem::new("打开数据表")
                .icon(IconName::Table2)
                .on_click(move |_, win, cx| {
                    let tbl = r1.clone();
                    v1.update(cx, |this, cx| {
                        this.open_table_from_folio(tbl, win, cx);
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

    /// 鲜活克制的首页入场画布（无表态：随时间流转的中文问候 + 动态 ASCII 锦鲤池塘 + 四枚入口卡）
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
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.56,
                    cx,
                ))
            })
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
