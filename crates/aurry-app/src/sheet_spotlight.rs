//! 表格「筛选行 / 定位列」浮窗与流式全表筛选。
//!
//! 从 `sheet_view.rs` 拆出：浮窗渲染、回车流式筛选（首行即达、接管不重扫）、
//! 首行聚焦动效与空表扫描态。执行层与内核共用 `aurry_storage::sheet_query` 编译器。

use std::time::{Duration, Instant};

use aurry_core::DEFAULT_SHEET_WINDOW;
use aurry_proto::{SensitivityLevel, SheetColumn, SheetPage, WorkbenchAction};
use aurry_storage::LiveGlobalFilterEvent;
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::{ROW_NUM_GUTTER_WIDTH, seed_initial_tiles_into_cache};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, LiveGlobalFilterState};

/// 将列索引拆分为「左侧固定列（保持固定顺序）」与「右侧可横滚列（保持原表顺序）」
pub(crate) fn split_column_indices_by_pins(
    cols: &[SheetColumn],
    pinned_names: &[String],
) -> (Vec<usize>, Vec<usize>) {
    if pinned_names.is_empty() {
        return (Vec::new(), (0..cols.len()).collect());
    }
    let mut pinned = Vec::with_capacity(pinned_names.len());
    for name in pinned_names {
        if let Some(idx) = cols.iter().position(|c| &c.name == name)
            && !pinned.contains(&idx)
        {
            pinned.push(idx);
        }
    }
    let unpinned: Vec<usize> = (0..cols.len())
        .filter(|idx| !pinned.contains(idx))
        .collect();
    (pinned, unpinned)
}

impl AurryWorkspace {
    pub(crate) fn toggle_column_spotlight(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_any_open = self.sheet.sheet_search_open || self.sheet.column_spotlight_open;
        self.sheet.column_spotlight_open = !self.sheet.column_spotlight_open;
        if self.sheet.column_spotlight_open {
            if !was_any_open {
                self.sheet.spotlight_anim_epoch = self.sheet.spotlight_anim_epoch.wrapping_add(1);
            }
            self.sheet.sheet_search_open = false;
            self.io.export_popover_open = false;
            self.db_menu_open = false;
            self.sheet.open_filter_column = None;
            self.sheet.column_spotlight_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn column_matches_spotlight_query(
        col_idx: usize,
        col: &SheetColumn,
        raw_query: &str,
    ) -> bool {
        let q = raw_query.trim();
        if q.is_empty() {
            return true;
        }
        let num_str = format!("{}", col_idx + 1);
        let hash_num = format!("#{}", col_idx + 1);
        if num_str == q || hash_num == q || num_str.contains(q.trim_start_matches('#')) && q.trim_start_matches('#').chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
        matches_pinyin_text(&col.name, q)
            || col.short_type_badge().contains(q)
    }

    pub(crate) fn current_sheet_pin_key(&self) -> String {
        self.snapshot
            .focused_table
            .as_ref()
            .map(|t| t.qualified_sql())
            .unwrap_or_else(|| "__ad_hoc_sql__".to_string())
    }

    pub(crate) fn current_pinned_column_names(&self) -> &[String] {
        let key = self.current_sheet_pin_key();
        self.sheet
            .pinned_columns
            .get(&key)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn is_column_pinned(&self, col_name: &str) -> bool {
        self.current_pinned_column_names()
            .iter()
            .any(|n| n == col_name)
    }

    /// 切换指定列的左侧固定状态（支持同时固定多列，按表独立记忆）
    pub(crate) fn toggle_pin_column(&mut self, col_name: String, cx: &mut Context<Self>) {
        let key = self.current_sheet_pin_key();
        let list = self.sheet.pinned_columns.entry(key).or_default();
        let toast = if let Some(pos) = list.iter().position(|n| n == &col_name) {
            list.remove(pos);
            format!("已取消固定「{}」", col_name)
        } else {
            list.push(col_name.clone());
            format!("已将「{}」固定到左侧", col_name)
        };
        if list.is_empty() {
            let k_rm = self.current_sheet_pin_key();
            self.sheet.pinned_columns.remove(&k_rm);
        }
        self.show_ephemeral_toast(toast, cx);
        cx.notify();
    }

    /// 一键取消当前表的全部固定列
    pub(crate) fn unpin_all_columns(&mut self, cx: &mut Context<Self>) {
        let key = self.current_sheet_pin_key();
        if self.sheet.pinned_columns.remove(&key).is_some() {
            self.show_ephemeral_toast("已取消全部固定列", cx);
            cx.notify();
        }
    }

    /// 精确计算目标列横向像素偏移并秒跳至舒适可视位置（自动感知左侧固定列，200 列宽表秒级找列）
    pub(crate) fn jump_sheet_to_column(&mut self, col_idx: usize, cx: &mut Context<Self>) {
        let Some(page) = self.snapshot.sheet_page.clone() else {
            return;
        };
        if col_idx >= page.columns.len() {
            return;
        }
        let (pinned, unpinned) =
            split_column_indices_by_pins(&page.columns, self.current_pinned_column_names());
        if !pinned.contains(&col_idx) {
            let mut x_acc = 0.0f32;
            for &ci in &unpinned {
                if ci == col_idx {
                    break;
                }
                let w = self
                    .sheet
                    .sheet_cached_col_widths
                    .get(ci)
                    .copied()
                    .unwrap_or_else(|| self.effective_col_width(&page.columns[ci], &page.rows, ci));
                x_acc += w;
            }
            let max_x = f32::from(self.sheet.sheet_h_scroll_handle.max_offset().x).max(0.0);
            let target_x = if max_x > 0.5 {
                (x_acc - 72.0).clamp(0.0, max_x)
            } else {
                (x_acc - 72.0).max(0.0)
            };
            self.sheet
                .sheet_h_scroll_handle
                .set_offset(point(px(-target_x), px(0.0)));
        }
        self.sheet.highlighted_sheet_col = Some(col_idx);
        self.sheet.focused_sheet_column = Some(page.columns[col_idx].name.clone());
        self.sheet.column_spotlight_open = false;
        cx.notify();
    }

    pub(crate) fn jump_to_first_matching_column(&mut self, query: &str, cx: &mut Context<Self>) {
        let found = self.snapshot.sheet_page.as_ref().and_then(|p| {
            p.columns
                .iter()
                .enumerate()
                .find(|(ci, col)| Self::column_matches_spotlight_query(*ci, col, query))
                .map(|(ci, _)| ci)
        });
        if let Some(ci) = found {
            self.jump_sheet_to_column(ci, cx);
        }
    }

    /// 极光光学定位舱（Unified Sheet Spotlight）：
    /// 由表头左上角 `#`（或 ⌘F）唤起，居中偏下悬浮呈现，带 120Hz 光学放大镜缩放弹出动效；
    /// 回车执行筛选并自动收起，筛选结果如普通筛选般纯净展示、零单元格高亮干扰。
    pub(crate) fn render_sheet_spotlight_bar(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_col_mode = self.sheet.column_spotlight_open && !self.sheet.sheet_search_open;
        let anim_epoch = self.sheet.spotlight_anim_epoch;

        // 过滤行模式状态（纯输入态，按回车才真正触发筛选并自动收起）
        let search_input_val = self.sheet.sheet_search_input.read(cx).value().to_string();
        let search_trimmed = search_input_val.trim().to_string();
        let applied_q = page.global_search_query.clone();
        let has_typed = !search_trimmed.is_empty();
        let is_filtered = applied_q.is_some();

        // 定位列模式状态
        let col_query = self.sheet.column_spotlight_input.read(cx).value().to_string();
        let total_cols = page.columns.len();
        let hi_col = self.sheet.highlighted_sheet_col;
        let matched_cols: Vec<(usize, SheetColumn)> = if is_col_mode {
            page.columns
                .iter()
                .enumerate()
                .filter(|(ci, col)| Self::column_matches_spotlight_query(*ci, col, &col_query))
                .map(|(ci, col)| (ci, col.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let matched_col_count = matched_cols.len();

        // 浮层弹出使用设计系统统一的轻微回弹曲线
        let loupe_spring = crate::ds::motion::ease_out_back;
        let veil_base = pal.veil();
        let accent = pal.accent;
        let rest_border = if is_filtered || is_col_mode {
            pal.accent_border
        } else {
            pal.glass_border
        };
        let is_dark = pal.is_dark;

        // 核心放大镜指令胶囊（顶部居中偏下 116px，黄金视觉落点）
        let spotlight_card = div()
            .id("sheet-unified-spotlight-panel")
            .occlude()
            .rounded(px(20.0))
            .bg(pal.glass_panel)
            .border_1()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // 顶层精工指令栏：左端光学放大镜徽章 + 宽阔无边框输入 + 右侧动作与「过滤行 | 定位列」分段器
            .child(
                div()
                    .h(px(56.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    // 光学放大镜透镜徽章（随弹出动画微幅聚焦闪耀）
                    .child(
                        div()
                            .size(px(34.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(vec_icon(
                                if is_col_mode {
                                    IconName::Columns3
                                } else {
                                    IconName::Search
                                },
                                15.5,
                                pal.accent,
                            )),
                    )
                    // 零干扰无边框主输入框
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.5))
                            .child(if is_col_mode {
                                Input::new(&self.sheet.column_spotlight_input).appearance(false)
                            } else {
                                Input::new(&self.sheet.sheet_search_input).appearance(false)
                            }),
                    )
                    // 右侧紧凑状态/回车确认/清除（按需现身，平时绝对静谧）
                    .when(is_col_mode, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.5))
                                .py(px(2.5))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.hairline)
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .text_color(pal.ink_muted)
                                .child(format!("{} / {}", matched_col_count, total_cols)),
                        )
                    })
                    .when(!is_col_mode && is_filtered, |d| {
                        d.child(
                            div()
                                .id("sheet-search-clear-btn")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .px(px(8.5))
                                .py(px(3.5))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .hover(|s| {
                                    s.bg(pal.surface_hover).text_color(pal.ink_primary)
                                })
                                .text_size(px(11.0))
                                .text_color(pal.ink_secondary)
                                .tooltip(|window, cx| {
                                    Tooltip::new("清除当前全表筛选并恢复全部行")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.clear_sheet_global_filter(win, cx);
                                }))
                                .child("清除"),
                        )
                    })
                    .when(!is_col_mode && has_typed, |d| {
                        d.child(
                            div()
                                .id("sheet-search-confirm-btn")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .h(px(26.0))
                                .px(px(10.0))
                                .rounded_full()
                                .bg(pal.accent)
                                .hover(|s| s.opacity(0.9))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_sheet_global_filter_now(win, cx);
                                }))
                                .child("↵ 筛选"),
                        )
                    })
                    // 右侧嵌入式双模式分段胶囊（过滤行 | 定位列）
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(2.5))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("spotlight-tab-filter-rows")
                                    .cursor_pointer()
                                    .h(px(24.0))
                                    .px(px(9.5))
                                    .rounded_full()
                                    .when(!is_col_mode, |d| {
                                        d.bg(pal.surface)
                                            .border_1()
                                            .border_color(pal.border_strong)
                                    })
                                    .when(is_col_mode, |d| {
                                        d.hover(|s| s.bg(pal.surface_hover))
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(if !is_col_mode {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if !is_col_mode {
                                        pal.ink_primary
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.open_sheet_search(win, cx);
                                    }))
                                    .child("过滤行"),
                            )
                            .child(
                                div()
                                    .id("spotlight-tab-jump-cols")
                                    .cursor_pointer()
                                    .h(px(24.0))
                                    .px(px(9.5))
                                    .rounded_full()
                                    .when(is_col_mode, |d| {
                                        d.bg(pal.surface)
                                            .border_1()
                                            .border_color(pal.border_strong)
                                    })
                                    .when(!is_col_mode, |d| {
                                        d.hover(|s| s.bg(pal.surface_hover))
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(if is_col_mode {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_col_mode {
                                        pal.ink_primary
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !this.sheet.column_spotlight_open {
                                            this.toggle_column_spotlight(win, cx);
                                        } else {
                                            this.sheet.sheet_search_open = false;
                                            this.sheet.column_spotlight_input
                                                .update(cx, |inp, cx| inp.focus(win, cx));
                                            cx.notify();
                                        }
                                    }))
                                    .child("定位列"),
                            ),
                    ),
            )
            // 定位列模式：精致 2 列语义色点卡片矩阵（点击即跳至目标列并自动收起）
            .when(is_col_mode, |panel| {
                let pairs: Vec<Vec<(usize, SheetColumn)>> = matched_cols
                    .into_iter()
                    .take(240)
                    .collect::<Vec<_>>()
                    .chunks(2)
                    .map(|c| c.to_vec())
                    .collect();
                panel.child(
                    div()
                        .id("col-spotlight-grid")
                        .w_full()
                        .max_h(px(336.0))
                        .overflow_y_scrollbar()
                        .border_t_1()
                        .border_color(pal.hairline)
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(pairs.is_empty(), |el| {
                            el.child(
                                div()
                                    .py(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_faint)
                                    .child("未找到匹配的列"),
                            )
                        })
                        .children(pairs.into_iter().enumerate().map(|(row_i, pair)| {
                            let needs_spacer = pair.len() == 1;
                            div()
                                .id(("col-spot-row", row_i))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .children(pair.into_iter().map(|(ci, col)| {
                                    let is_hi = hi_col == Some(ci);
                                    let is_pinned = self.is_column_pinned(&col.name);
                                    let dot_color = match col.sensitivity {
                                        SensitivityLevel::Secret => pal.cinnabar_danger,
                                        SensitivityLevel::Sensitive => pal.amber_warn,
                                        _ => {
                                            if col.is_numeric {
                                                pal.accent
                                            } else if col.is_temporal() {
                                                pal.jade_ok
                                            } else if col.short_type_badge() == "布尔" {
                                                pal.pulse
                                            } else {
                                                pal.ink_faint
                                            }
                                        }
                                    };
                                    div()
                                        .id(("col-spot-item", ci))
                                        .flex_1()
                                        .min_w_0()
                                        .cursor_pointer()
                                        .h(px(36.0))
                                        .px(px(10.0))
                                        .rounded(px(10.0))
                                        .bg(if is_hi {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .border_color(if is_hi {
                                            pal.accent_border
                                        } else {
                                            pal.hairline
                                        })
                                        .hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .border_color(pal.border_strong)
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.jump_sheet_to_column(ci, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(7.0))
                                                .child(
                                                    div()
                                                        .size(px(6.5))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(dot_color),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .font_family(mono_font_family())
                                                        .font_features(tabular_nums())
                                                        .text_size(px(10.0))
                                                        .text_color(if is_hi {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_faint
                                                        })
                                                        .child(format!("#{:02}", ci + 1)),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(ts.caption)
                                                        .font_weight(if is_hi {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::MEDIUM
                                                        })
                                                        .text_color(if is_hi {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_primary
                                                        })
                                                        .child(col.name.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .when(is_pinned, |el| {
                                                    el.child(vec_icon(IconName::Pin, 9.5, pal.accent))
                                                })
                                                .child(
                                                    div()
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_faint)
                                                        .child(col.short_type_badge()),
                                                ),
                                        )
                                }))
                                .when(needs_spacer, |row| row.child(div().flex_1().min_w_0()))
                        })),
                )
            })
            .with_animation(
                ("sheet-spotlight-loupe-card", anim_epoch),
                Animation::new(crate::ds::motion::scaled_duration(
                    Duration::from_millis(260),
                    self.snapshot.settings.reduced_motion,
                ))
                .with_easing(loupe_spring),
                move |card, delta| {
                    let clamped = delta.clamp(0.0, 1.0);
                    // 光学放大镜对称扩幅：436px -> 572px（带 2.8% 微幅聚焦回弹）
                    let width_px = 436.0 + 136.0 * delta;
                    // 轻柔落焦位移与折射光晕收束
                    let lift_px = -16.0 * (1.0 - clamped);
                    let glow_alpha = (0.34 * (1.0 - clamped * 0.55)).max(0.10) * clamped;
                    let drop_alpha = if is_dark { 0.48 } else { 0.14 } * clamped;
                    let rim = if clamped < 0.85 {
                        accent.opacity(0.62 * clamped + 0.18)
                    } else {
                        rest_border
                    };
                    card.w(px(width_px))
                        .mt(px(lift_px))
                        .opacity(clamped)
                        .border_color(rim)
                        .shadow(vec![
                            BoxShadow {
                                color: hsla(0.0, 0.0, 0.0, drop_alpha),
                                offset: point(px(0.0), px(18.0 * clamped)),
                                blur_radius: px(42.0 * clamped),
                                spread_radius: px(-6.0),
                                inset: false,
                            },
                            BoxShadow {
                                color: accent.opacity(glow_alpha),
                                offset: point(px(0.0), px(0.0)),
                                blur_radius: px(22.0 * delta.max(0.0)),
                                spread_radius: px(1.0),
                                inset: false,
                            },
                        ])
                },
            );

        // 轻薄光学景深幕布：点击空白处即收起，框体居中偏下 116px（黄金视觉聚焦区）
        div()
            .id("sheet-spotlight-backdrop")
            .absolute()
            .inset_0()
            .pt(px(116.0))
            .flex()
            .items_start()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_sheet_search(cx);
                }),
            )
            .child(spotlight_card)
            .with_animation(
                ("sheet-spotlight-veil", anim_epoch),
                Animation::new(crate::ds::motion::scaled_duration(
                    Duration::from_millis(180),
                    self.snapshot.settings.reduced_motion,
                )),
                move |veil, t| veil.bg(veil_base.opacity(t.clamp(0.0, 1.0))),
            )
    }

    pub(crate) fn open_sheet_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_any_open = self.sheet.sheet_search_open || self.sheet.column_spotlight_open;
        if !was_any_open {
            self.sheet.spotlight_anim_epoch = self.sheet.spotlight_anim_epoch.wrapping_add(1);
        }
        self.sheet.sheet_search_open = true;
        self.sheet.column_spotlight_open = false;
        self.io.export_popover_open = false;
        self.db_menu_open = false;
        self.sheet.open_filter_column = None;
        let current_applied = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| p.global_search_query.clone())
            .unwrap_or_default();
        let cur_input = self.sheet.sheet_search_input.read(cx).value().to_string();
        if cur_input != current_applied {
            self.sheet.sheet_search_input.update(cx, |inp, cx| {
                inp.set_value(current_applied, window, cx);
                inp.focus(window, cx);
            });
        } else {
            self.sheet.sheet_search_input.update(cx, |inp, cx| {
                inp.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn close_sheet_search(&mut self, cx: &mut Context<Self>) {
        self.sheet.sheet_search_open = false;
        self.sheet.column_spotlight_open = false;
        cx.notify();
    }

    /// 中断并清空当前流式全表筛选（切换表/重新排序/取消筛选时调用，零任务残留）
    pub(crate) fn cancel_live_global_filter(&mut self, cx: &mut Context<Self>) {
        if self.tasks.live_filter_slot.cancel() {
            self.kernel.interrupt_ui();
        }
        self.sheet.live_filter = None;
        self.tasks.first_row_fx_slot.cancel();
        cx.notify();
    }

    /// 中途手动停止流式扫描，保留截至目前已扫出的全部命中行供浏览
    pub(crate) fn stop_live_global_filter_keep_rows(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut lf) = self.sheet.live_filter {
            lf.scanning = false;
            lf.stopped_early = true;
            lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
        }
        if self.tasks.live_filter_slot.cancel() {
            self.kernel.interrupt_ui();
        }
        cx.notify();
    }

    /// 零闪烁无缝接管：流式筛选完成后把 `KernelActor` 采纳的页结果直接注入 2D 瓦片缓存，不跳滚动条
    pub(crate) fn adopt_live_filter_into_sheet_cache(&mut self, page: Option<&SheetPage>) {
        self.sheet.sheet_epoch = self.sheet.sheet_epoch.wrapping_add(1);
        self.tasks.sheet_tile_slot.cancel();
        self.sheet.sheet_tile_cache.invalidate_all();
        self.sheet.sheet_fetch_in_flight = false;
        self.sheet.sheet_desired_tiles.clear();
        if let Some(p) = page {
            seed_initial_tiles_into_cache(&self.sheet.sheet_tile_cache, p);
        }
        self.sheet.live_filter = None;
    }

    /// 清除全表筛选、恢复完整数据表并自动收起浮窗
    pub(crate) fn clear_sheet_global_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet.sheet_search_open = false;
        self.sheet.column_spotlight_open = false;
        self.cancel_live_global_filter(cx);
        self.sheet.sheet_search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        let has_active = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| p.global_search_query.as_ref())
            .is_some();
        if has_active {
            self.apply_action(
                WorkbenchAction::SetGlobalTableFilter { query: None },
                "用户",
                window,
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// 回车触发流式全表筛选并自动收起浮窗：
    /// 瞬间清空表格 -> 后台 DuckDB 游标命中一行即加入一行 -> 首行抵达触发科幻光学放大镜聚焦
    pub(crate) fn apply_sheet_global_filter_now(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.sheet.sheet_search_input.read(cx).value().trim().to_string();
        self.sheet.sheet_search_open = false;
        self.sheet.column_spotlight_open = false;
        if raw.is_empty() {
            self.clear_sheet_global_filter(window, cx);
            return;
        }
        self.start_streaming_global_filter(raw, window, cx);
    }

    /// 启动真正的逐行流式全表筛选（运行于独立 `ui_conn`，完全不阻塞主线程与 `KernelActor`）
    pub(crate) fn start_streaming_global_filter(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.snapshot.sheet_page.clone() else {
            return;
        };
        let base_sql = self
            .snapshot
            .active_base_sql
            .clone()
            .unwrap_or_else(|| page.sql.clone());
        let raw_filters: Vec<(String, String)> = page
            .active_filters
            .iter()
            .map(|f| (f.column.clone(), f.raw_expr.clone()))
            .collect();
        let sort_reqs: Vec<(String, bool)> = page
            .sort_states
            .iter()
            .map(|s| (s.column.clone(), s.descending))
            .collect();

        // 作废旧一代筛选并立刻将表格清空至 0 行，静待首行抵达
        let ticket = self.tasks.live_filter_slot.begin();
        let seq = ticket.generation;
        let cancel_for_worker = ticket.cancel.clone();
        self.tasks.sheet_tile_slot.cancel();
        self.tasks.view_accel_slot.cancel();
        self.kernel.interrupt_ui();

        self.sheet.sheet_viewport_top_row = 0;
        self.sheet.sheet_viewport_sub_px = 0.0;
        self.sheet.selection_anchor = None;
        self.sheet.selection_focus = None;
        self.sheet.highlighted_sheet_row = None;
        self.tasks.first_row_fx_slot.cancel();

        self.sheet.live_filter = Some(LiveGlobalFilterState {
            seq,
            query: query.clone(),
            rows: Vec::new(),
            total_matched: 0,
            scanning: true,
            stopped_early: false,
            started_at: Instant::now(),
            elapsed_ms: 0,
        });
        cx.notify();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LiveGlobalFilterEvent>();
        let pool = self.kernel.read_pool();
        let query_worker = query.clone();
        let physical_tbl = self.snapshot.active_physical_table_sql.clone();
        let max_buf = (DEFAULT_SHEET_WINDOW as usize).max(512);

        // 在独立 OS 线程运行 DuckDB 游标流式扫描（零 Tokio reactor 依赖，绝不阻塞 GPUI 主线程）
        std::thread::spawn(move || {
            let tx_err = tx.clone();
            if let Err(err) = pool.stream_global_filter_on_pool(
                &base_sql,
                physical_tbl.as_deref(),
                &raw_filters,
                &sort_reqs,
                &query_worker,
                max_buf,
                &cancel_for_worker,
                move |ev| {
                    let _ = tx.send(ev);
                },
            ) {
                let _ = tx_err.send(LiveGlobalFilterEvent::Error(format!("{}", err)));
            }
        });

        // 轻量 GPUI 原生计时心跳：扫描中每 100ms 刷新一次计时数字，扫描结束或切换即自动退出
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if let Some(ref mut lf) = this.sheet.live_filter
                            && lf.seq == seq
                            && lf.scanning
                        {
                            lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
                            cx.notify();
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        let query_done = query;
        let stream_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(first_ev) = rx.recv().await {
                // 合并同一帧内已就绪的所有事件，确保 120FPS 流畅不卡顿
                let mut events = vec![first_ev];
                while let Ok(more) = rx.try_recv() {
                    events.push(more);
                }
                let mut finished = false;
                let _ = this.update_in(cx, |this, window, cx| {
                    if !this.tasks.live_filter_slot.is_current(seq) {
                        finished = true;
                        return;
                    }
                    for ev in events {
                        match ev {
                            LiveGlobalFilterEvent::Batch {
                                rows,
                                total_matched,
                            } => {
                                let mut trigger_first_row_fx = false;
                                if let Some(ref mut lf) = this.sheet.live_filter
                                    && lf.seq == seq
                                {
                                    let was_empty = lf.rows.is_empty();
                                    lf.rows.extend(rows);
                                    lf.total_matched = total_matched;
                                    lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
                                    if was_empty && !lf.rows.is_empty() {
                                        trigger_first_row_fx = true;
                                    }
                                }
                                if trigger_first_row_fx && !this.snapshot.settings.reduced_motion {
                                    // 首行抵达瞬间触发首行聚焦动效，860ms 后自动消隐
                                    let fx_gen = this.tasks.first_row_fx_slot.begin().generation;
                                    let fx_task = cx.spawn(async move |this, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(860))
                                            .await;
                                        let _ = this.update(cx, |this, cx| {
                                            if this.tasks.first_row_fx_slot.is_current(fx_gen) {
                                                this.tasks.first_row_fx_slot.finish(fx_gen);
                                                cx.notify();
                                            }
                                        });
                                    });
                                    this.tasks.first_row_fx_slot.attach(fx_gen, fx_task);
                                }
                                cx.notify();
                            }
                            LiveGlobalFilterEvent::Progress { total_matched } => {
                                if let Some(ref mut lf) = this.sheet.live_filter
                                    && lf.seq == seq
                                {
                                    lf.total_matched = total_matched;
                                    lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
                                    cx.notify();
                                }
                            }
                            LiveGlobalFilterEvent::Done {
                                final_sql,
                                direct_table_sql,
                                view_rid_table,
                                sort_states,
                                active_filters,
                                total_matched,
                                elapsed_ms,
                                cancelled,
                            } => {
                                finished = true;
                                this.tasks.live_filter_slot.finish(seq);
                                let mut adopted_rows: Option<Vec<Vec<Option<String>>>> = None;
                                if let Some(ref mut lf) = this.sheet.live_filter
                                    && lf.seq == seq
                                {
                                    lf.scanning = false;
                                    lf.stopped_early = cancelled;
                                    lf.total_matched = total_matched;
                                    lf.elapsed_ms = elapsed_ms;
                                    if !cancelled {
                                        adopted_rows = Some(lf.rows.clone());
                                    }
                                }
                                let base_page = this.snapshot.sheet_page.clone();
                                if let (Some(initial_rows), Some(mut page)) =
                                    (adopted_rows, base_page)
                                {
                                    let col_len = page.columns.len();
                                    page.rows = initial_rows
                                        .into_iter()
                                        .map(|mut r| {
                                            r.resize(col_len, None);
                                            r
                                        })
                                        .collect();
                                    page.sql = final_sql;
                                    page.direct_table_sql = direct_table_sql;
                                    page.view_rid_table = view_rid_table;
                                    page.sort_states = sort_states;
                                    page.active_filters = active_filters;
                                    page.global_search_query = Some(query_done.clone());
                                    page.total_rows = total_matched;
                                    page.offset = 0;
                                    page.elapsed_ms = elapsed_ms;
                                    page.row_count_estimated = false;
                                    this.apply_action(
                                        WorkbenchAction::AdoptGlobalTableFilterResult {
                                            query: query_done.clone(),
                                            page,
                                        },
                                        "用户",
                                        window,
                                        cx,
                                    );
                                } else {
                                    cx.notify();
                                }
                            }
                            LiveGlobalFilterEvent::Error(msg) => {
                                finished = true;
                                this.tasks.live_filter_slot.finish(seq);
                                this.sheet.live_filter = None;
                                this.show_ephemeral_toast(format!("全表筛选失败：{}", msg), cx);
                                cx.notify();
                            }
                        }
                    }
                });
                if finished {
                    break;
                }
            }
        });
        self.tasks.live_filter_slot.attach(seq, stream_task);
    }

    /// 首行抵达瞬间触发的「科幻光学放大镜聚焦 + 横向光子扫描刃」120Hz GPU 动效叠加层（非阻塞，820ms 自动消隐，零永久高亮）
    pub(crate) fn render_first_row_scifi_magnifier_overlay(
        &self,
        row_h_px: f32,
        pal: InkPalette,
    ) -> impl IntoElement {
        let fx_epoch = self.tasks.first_row_fx_slot.generation();
        let scan = pal.scan();
        let cyan = scan.beam;
        let ice = scan.ice;
        let accent = pal.accent;
        let is_dark = pal.is_dark;

        div()
            .id(("first-row-scifi-root", fx_epoch))
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(row_h_px + 34.0))
            .overflow_hidden()
            .with_animation(
                ("first-row-scifi-magnifier", fx_epoch),
                Animation::new(Duration::from_millis(820)),
                move |root, t| {
                    let t = t.clamp(0.0, 1.0);
                    // 三段式光学编排：
                    // 0.00..0.28 超空间光学聚焦锁入 | 0.28..0.68 锁定微光 + 光子刃横扫 | 0.68..1.00 全息消隐
                    let lock_p = (t / 0.28).clamp(0.0, 1.0);
                    let lock_ease = 1.0 - (1.0 - lock_p).powi(3);
                    let fade_out = if t > 0.66 {
                        1.0 - ((t - 0.66) / 0.34).clamp(0.0, 1.0).powi(2)
                    } else {
                        1.0
                    };
                    let master_alpha = (lock_ease * 1.15).min(1.0) * fade_out;

                    // 横向光子扫描刃（0.04..0.66 从左至右切过整条第 1 行）
                    let sweep_p = ((t - 0.04) / 0.62).clamp(0.0, 1.0);
                    let sweep_ease = 1.0 - (1.0 - sweep_p).powi(2);
                    let sweep_alpha = if sweep_p <= 0.0 || sweep_p >= 1.0 {
                        0.0
                    } else {
                        (sweep_p * 4.5).min(1.0) * ((1.0 - sweep_p) * 3.0).min(1.0)
                    };

                    // 首行柔和全息光雾与上下等离激元发丝边线（迅速亮起并彻底消退）
                    let wash_alpha =
                        (if is_dark { 0.14 } else { 0.09 }) * master_alpha * (1.0 - t * 0.45);
                    let hairline_alpha = 0.85 * master_alpha;

                    // 光学放大镜圆环尺寸：88px -> 44px 极速锁焦 -> 消隐期微扩至 56px
                    let dissolve_expand = if t > 0.66 {
                        ((t - 0.66) / 0.34) * 12.0
                    } else {
                        0.0
                    };
                    let ring_size = 88.0 - 44.0 * lock_ease + dissolve_expand;
                    let bracket_pad = 16.0 * (1.0 - lock_ease) + 2.0 + dissolve_expand * 0.6;
                    let reticle_box = ring_size + bracket_pad * 2.0;
                    let reticle_center_x =
                        ROW_NUM_GUTTER_WIDTH + 34.0 + 36.0 * sweep_ease * (1.0 - t * 0.35);
                    let reticle_center_y = row_h_px * 0.5 + 1.0;

                    root
                        // 1. 第 1 行瞬态全息薄雾 + 上下等离激元发光发丝线
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(row_h_px))
                                .bg(cyan.opacity(wash_alpha))
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(1.5))
                                        .bg(linear_gradient(
                                            90.0,
                                            linear_color_stop(cyan.opacity(hairline_alpha), 0.0),
                                            linear_color_stop(
                                                accent.opacity(hairline_alpha * 0.25),
                                                1.0,
                                            ),
                                        )),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(1.5))
                                        .bg(linear_gradient(
                                            90.0,
                                            linear_color_stop(cyan.opacity(hairline_alpha), 0.0),
                                            linear_color_stop(
                                                accent.opacity(hairline_alpha * 0.25),
                                                1.0,
                                            ),
                                        )),
                                )
                                // 2. 横向光子扫描光刃（从左至右划破第 1 行）
                                .when(sweep_alpha > 0.01, |row_fx| {
                                    row_fx.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left(relative(-0.14 + sweep_ease * 1.18))
                                            .w(px(210.0))
                                            .bg(linear_gradient(
                                                90.0,
                                                linear_color_stop(cyan.opacity(0.0), 0.0),
                                                linear_color_stop(
                                                    ice.opacity(0.58 * sweep_alpha),
                                                    0.72,
                                                ),
                                            ))
                                            .child(
                                                div()
                                                    .absolute()
                                                    .top_0()
                                                    .bottom_0()
                                                    .right_0()
                                                    .w(px(3.0))
                                                    .bg(ice.opacity(0.95 * sweep_alpha))
                                                    .shadow(vec![BoxShadow {
                                                        color: cyan.opacity(0.85 * sweep_alpha),
                                                        offset: point(px(0.0), px(0.0)),
                                                        blur_radius: px(16.0),
                                                        spread_radius: px(2.0),
                                                        inset: false,
                                                    }]),
                                            ),
                                    )
                                }),
                        )
                        // 3. 科幻光学放大镜瞄准透镜（4 角 HUD 锁定括弧 + 双层光学晶体环 + 高光反光点）
                        .child(
                            div()
                                .absolute()
                                .left(px((reticle_center_x - reticle_box * 0.5).max(8.0)))
                                .top(px((reticle_center_y - reticle_box * 0.5).max(-12.0)))
                                .size(px(reticle_box))
                                .opacity(master_alpha)
                                .flex()
                                .items_center()
                                .justify_center()
                                // 四角 HUD 光学锁定括弧
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size(px(9.0))
                                        .border_t_2()
                                        .border_l_2()
                                        .border_color(cyan),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .right_0()
                                        .size(px(9.0))
                                        .border_t_2()
                                        .border_r_2()
                                        .border_color(cyan),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .size(px(9.0))
                                        .border_b_2()
                                        .border_l_2()
                                        .border_color(cyan),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .right_0()
                                        .size(px(9.0))
                                        .border_b_2()
                                        .border_r_2()
                                        .border_color(cyan),
                                )
                                // 光学玻璃放大镜圆环 + 晶体内核 + 左上角反光星点
                                .child(
                                    div()
                                        .relative()
                                        .size(px(ring_size))
                                        .rounded_full()
                                        .bg(scan.lens_fill)
                                        .border_2()
                                        .border_color(ice.opacity(0.92))
                                        .shadow(vec![
                                            BoxShadow {
                                                color: cyan.opacity(0.75 * master_alpha),
                                                offset: point(px(0.0), px(0.0)),
                                                blur_radius: px(24.0),
                                                spread_radius: px(2.0),
                                                inset: false,
                                            },
                                            BoxShadow {
                                                color: accent.opacity(0.55 * master_alpha),
                                                offset: point(px(0.0), px(0.0)),
                                                blur_radius: px(10.0),
                                                spread_radius: px(0.0),
                                                inset: true,
                                            },
                                        ])
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        // 曲面光学镜片左上角高光反光点
                                        .child(
                                            div()
                                                .absolute()
                                                .top(px(ring_size * 0.17))
                                                .left(px(ring_size * 0.21))
                                                .size(px(5.0))
                                                .rounded_full()
                                                .bg(ice.opacity(0.85)),
                                        )
                                        .child(vec_icon(
                                            IconName::Search,
                                            17.0,
                                            if is_dark { ice } else { accent },
                                        )),
                                ),
                        )
                        // 4. 透镜右侧极简全息锁定角标（LOCKED · #1）
                        .child(
                            div()
                                .absolute()
                                .left(px(reticle_center_x + reticle_box * 0.5 + 8.0))
                                .top(px((reticle_center_y - 9.5).max(3.0)))
                                .opacity(master_alpha * lock_ease)
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(scan.badge_bg)
                                .border_1()
                                .border_color(cyan.opacity(0.85))
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(scan.badge_fg)
                                .child("LOCKED · #1"),
                        )
                },
            )
    }

    /// 表格清空等待首行抵达期间的「量子激光雷达扫描」空画布态
    pub(crate) fn render_live_filter_empty_stage(
        &self,
        lf: &LiveGlobalFilterState,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scan = pal.scan();
        let cyan = scan.beam;
        let ice = scan.ice;
        let query_short: String = lf.query.chars().take(18).collect();
        let elapsed_s = (lf.elapsed_ms as f32) / 1000.0;
        let scanning = lf.scanning;
        let seq = lf.seq;

        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            // 扫描中：顶部横贯一条 2px 科幻激光雷达往返光束
            .when(scanning, |stage| {
                stage.child(
                    div()
                        .w_full()
                        .h(px(2.5))
                        .relative()
                        .overflow_hidden()
                        .bg(cyan.opacity(0.10))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .w(px(240.0))
                                .bg(linear_gradient(
                                    90.0,
                                    linear_color_stop(cyan.opacity(0.0), 0.0),
                                    linear_color_stop(ice.opacity(0.95), 0.5),
                                ))
                                .with_animation(
                                    ("live-filter-radar-beam", seq),
                                    Animation::new(Duration::from_millis(1150)).repeat(),
                                    |beam, t| beam.left(relative(-0.22 + t * 1.28)),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .pt(px(96.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .when(scanning, |d| {
                        d.child(
                            div()
                                .px(px(16.0))
                                .py(px(10.0))
                                .rounded_full()
                                .bg(pal.glass_panel)
                                .border_1()
                                .border_color(cyan.opacity(0.50))
                                .shadow(pal.glass_panel_shadow(Some(cyan)))
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .size(px(8.0))
                                        .rounded_full()
                                        .bg(cyan)
                                        .shadow(vec![BoxShadow {
                                            color: cyan.opacity(0.85),
                                            offset: point(px(0.0), px(0.0)),
                                            blur_radius: px(10.0),
                                            spread_radius: px(1.0),
                                            inset: false,
                                        }]),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                        .child(format!("正在检索「{}」…", query_short)),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(11.0))
                                        .text_color(pal.ink_muted)
                                        .child(format!("{:.1}s", elapsed_s)),
                                )
                                .child(
                                    div()
                                        .id("live-filter-stop-empty-btn")
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(2.5))
                                        .rounded_full()
                                        .bg(pal.cinnabar_soft)
                                        .border_1()
                                        .border_color(pal.cinnabar_danger.opacity(0.45))
                                        .hover(|s| {
                                            s.bg(pal.cinnabar_danger)
                                                .text_color(pal.cinnabar_fg)
                                        })
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.cinnabar_danger)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.clear_sheet_global_filter(win, cx);
                                        }))
                                        .child("停止"),
                                ),
                        )
                    })
                    .when(!scanning, |d| {
                        d.child(
                            div()
                                .text_size(px(13.0))
                                .text_color(pal.ink_muted)
                                .child(format!("未找到包含「{}」的记录", query_short)),
                        )
                        .child(
                            div()
                                .id("live-filter-restore-all-btn")
                                .cursor_pointer()
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .hover(|s| s.bg(pal.accent).text_color(pal.accent_fg))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.clear_sheet_global_filter(win, cx);
                                }))
                                .child("恢复全部行"),
                        )
                    }),
            )
    }

    /// 极简全中文底部状态栏（体量统计 + 固定列一键清除 + 当前活跃筛选/多重排序 + 首行/末行 · 首列/末列 四向快跳）
    pub(crate) fn render_sheet_status_footer(
        &self,
        page: SheetPage,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let live_ref = self.sheet.live_filter.as_ref();
        let effective_total_rows = live_ref
            .map(|lf| lf.total_matched)
            .unwrap_or(page.total_rows);
        let total_rows = effective_total_rows as usize;
        let total_cols = page.columns.len();
        let (pinned_indices, _) =
            split_column_indices_by_pins(&page.columns, self.current_pinned_column_names());
        let pinned_cnt = pinned_indices.len();
        let active_global_q = live_ref
            .map(|lf| lf.query.as_str())
            .or(page.global_search_query.as_deref());
        let has_global_filter = active_global_q.is_some();
        let is_live_scanning = live_ref.is_some_and(|lf| lf.scanning);
        let is_live_stopped = live_ref.is_some_and(|lf| lf.stopped_early);
        let filter_summary: Option<String> = {
            let mut parts: Vec<String> = Vec::new();
            if let Some(gq) = active_global_q {
                let short: String = gq.chars().take(12).collect();
                if is_live_scanning {
                    parts.push(format!("全表检索「{}」…", short));
                } else if is_live_stopped {
                    parts.push(format!("全表含「{}」(已提前停止)", short));
                } else {
                    parts.push(format!("全表含「{}」", short));
                }
            }
            for f in &page.active_filters {
                parts.push(f.display_chip.clone());
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" · "))
            }
        };
        let sort_summary: Option<String> = if page.sort_states.is_empty() {
            None
        } else {
            Some(
                page.sort_states
                    .iter()
                    .map(|s| {
                        let arrow = if s.descending { "↓" } else { "↑" };
                        if s.pinyin_collation {
                            format!("{} 拼音{}", s.column, arrow)
                        } else {
                            format!("{} {}", s.column, arrow)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" · "),
            )
        };

        div()
            .h(px(26.0))
            .w_full()
            .px(px(14.0))
            .bg(pal.surface_subtle)
            .border_t_1()
            .border_color(pal.border)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .text_size(px(10.5))
            .text_color(pal.ink_muted)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .font_features(tabular_nums())
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child({
                                let rows_lit = self.sheet.sheet_search_open || has_global_filter;
                                div()
                                    .id("footer-row-count-filter-btn")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(4.5))
                                    .bg(if rows_lit {
                                        pal.accent_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .hover(|s| {
                                        s.bg(pal.surface_hover).text_color(pal.ink_primary)
                                    })
                                    .text_color(if rows_lit {
                                        pal.accent
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .tooltip(|window, cx| {
                                        let tip = if cfg!(target_os = "macos") {
                                            "点击筛选行 · 回车执行筛选 (⌘F)"
                                        } else {
                                            "点击筛选行 · 回车执行筛选 (Ctrl+F)"
                                        };
                                        Tooltip::new(tip).build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if this.sheet.sheet_search_open {
                                            this.close_sheet_search(cx);
                                        } else {
                                            this.open_sheet_search(win, cx);
                                        }
                                    }))
                                    .child(format!(
                                        "共 {}{}",
                                        if live_ref.is_none() && page.row_count_estimated {
                                            "~"
                                        } else {
                                            ""
                                        },
                                        format_cn_rows(effective_total_rows),
                                    ))
                            })
                            .child("·")
                            .child({
                                let cols_lit = self.sheet.column_spotlight_open
                                    || self.sheet.highlighted_sheet_col.is_some();
                                div()
                                    .id("footer-col-count-jump-btn")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(4.5))
                                    .bg(if self.sheet.column_spotlight_open {
                                        pal.accent_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .hover(|s| {
                                        s.bg(pal.surface_hover).text_color(pal.ink_primary)
                                    })
                                    .text_color(if cols_lit {
                                        pal.accent
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new("点击定位列 · 支持列名、拼音与列号秒跳")
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.toggle_column_spotlight(win, cx);
                                    }))
                                    .child(format!("{} 列", page.columns.len()))
                            })
                            .when(pinned_cnt > 0, |row| {
                                row.child(
                                    div()
                                        .id("footer-unpin-all-btn")
                                        .cursor_pointer()
                                        .px(px(6.5))
                                        .py(px(1.5))
                                        .rounded(px(4.5))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .hover(|s| s.opacity(0.85))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_color(pal.accent)
                                        .font_weight(FontWeight::MEDIUM)
                                        .tooltip(|window, cx| {
                                            Tooltip::new("点击取消全部固定列").build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.unpin_all_columns(cx);
                                        }))
                                        .child(vec_icon(IconName::Pin, 9.5, pal.accent))
                                        .child(format!("已固定 {} 列", pinned_cnt))
                                        .child(vec_icon(IconName::X, 9.0, pal.accent)),
                                )
                            }),
                    )
                    .when_some(filter_summary, |d, fs| {
                        d.child(div().h(px(10.0)).w(px(1.0)).flex_shrink_0().bg(pal.border))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_color(pal.accent)
                                    .child(vec_icon(IconName::Funnel, 10.0, pal.accent))
                                    .child(fs)
                                    .child(
                                        div()
                                            .id("footer-clear-filters")
                                            .cursor_pointer()
                                            .p(px(1.5))
                                            .rounded(px(3.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .tooltip(|window, cx| {
                                                Tooltip::new("清空全部筛选").build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.sheet.sheet_search_open = false;
                                                this.sheet.column_spotlight_open = false;
                                                this.cancel_live_global_filter(cx);
                                                this.sheet.sheet_search_input.update(cx, |inp, cx| {
                                                    inp.set_value("", win, cx)
                                                });
                                                this.apply_action(
                                                    WorkbenchAction::ClearColumnFilters,
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            }))
                                            .child(vec_icon(IconName::X, 9.5, pal.accent)),
                                    ),
                            )
                    })
                    .when_some(sort_summary, |d, ss| {
                        d.child(div().h(px(10.0)).w(px(1.0)).flex_shrink_0().bg(pal.border))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_color(pal.ink_secondary)
                                    .child(vec_icon(IconName::ArrowUpDown, 10.0, pal.accent))
                                    .child(ss),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(total_rows > 0, |d| {
                        let last_ix = total_rows.saturating_sub(1);
                        d.child(
                            div()
                                .id("jump-first-row")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jump_sheet_to_row(0, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpToLine, 10.5, pal.ink_muted))
                                .child("首行"),
                        )
                        .child(
                            div()
                                .id("jump-last-row")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_sheet_to_row(last_ix as u64, cx);
                                }))
                                .child(vec_icon(IconName::ArrowDownToLine, 10.5, pal.ink_muted))
                                .child("末行"),
                        )
                    })
                    .when(total_rows > 0 && total_cols > 1, |d| {
                        d.child(div().h(px(10.0)).w(px(1.0)).flex_shrink_0().bg(pal.border))
                    })
                    .when(total_cols > 1, |d| {
                        d.child(
                            div()
                                .id("jump-first-col")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sheet
                                        .sheet_h_scroll_handle
                                        .set_offset(point(px(0.0), px(0.0)));
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::ArrowLeft, 10.5, pal.ink_muted))
                                .child("首列"),
                        )
                        .child(
                            div()
                                .id("jump-last-col")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let max_x = this.sheet.sheet_h_scroll_handle.max_offset().x;
                                    this.sheet
                                        .sheet_h_scroll_handle
                                        .set_offset(point(-max_x, px(0.0)));
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::ArrowRight, 10.5, pal.ink_muted))
                                .child("末列"),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod pin_column_tests {
    use super::split_column_indices_by_pins;
    use aurry_proto::{SensitivityLevel, SheetColumn};

    fn dummy_col(name: &str) -> SheetColumn {
        SheetColumn {
            name: name.to_string(),
            data_type: "VARCHAR".to_string(),
            is_numeric: false,
            sensitivity: SensitivityLevel::Public,
        }
    }

    #[test]
    fn split_pinned_columns_preserves_pin_order_and_unpinned_table_order() {
        let cols = vec![
            dummy_col("编号"),
            dummy_col("姓名"),
            dummy_col("部门"),
            dummy_col("金额"),
        ];
        let pins = vec!["金额".to_string(), "姓名".to_string(), "不存在列".to_string()];
        let (p, u) = split_column_indices_by_pins(&cols, &pins);
        assert_eq!(p, vec![3, 1]);
        assert_eq!(u, vec![0, 2]);
    }
}
