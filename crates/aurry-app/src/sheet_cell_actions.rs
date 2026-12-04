//! 数据表工作台 · 多表无缝穿梭标签轨、瞬时切表检索浮层、分析师级单元格右键菜单、完整值透视舱与导出工作台直连
//!
//! 设计原则：专业 · 强大 · 克制
//! - 多表标签轨仅在工作区拥有 ≥ 2 张表时呈现（单表场景零垂直占用），支持一键切表、关闭标签与 `+ 切表` 拼音检索直达；
//! - 双击单元格或右键「查看完整内容」瞬开完整透视弹窗（自动检测并格式化 JSON，显示字符/字节数，一键复制）；
//! - 单元格右键支持「仅筛选此值 (=)」「排除此值 (!=)」「复制为 SQL 条件」「复制选中列为 SQL IN (...)」；
//! - 快捷导出浮窗底部一键直连「导出工作台」精调列筛选/脱敏规则。

use std::collections::HashSet;

use aurry_proto::{FolioTableCard, SensitivityLevel, SheetColumn, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{format_cn_table_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::folio_inspector::{
    InspectedCellSnapshot, first_matching_column_name, format_full_table_tooltip,
};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

/// SQL 标识符安全双引号转义（DuckDB 标准）
pub(crate) fn quote_sql_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// 构造单格漏斗筛选表达式（严格适配 `duck_filters::compile_column_filter_predicate`）
///
/// 返回 `None` 表示非空但纯空白字符串无法用等号筛选（避免传入空值触发编译器报错）。
pub(crate) fn build_cell_filter_expr(val: Option<&str>, exclude: bool) -> Option<String> {
    match val {
        None => Some(if exclude { "!null" } else { "null" }.to_string()),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if exclude {
                Some(format!("!={}", trimmed))
            } else {
                Some(format!("={}", trimmed))
            }
        }
    }
}

fn format_sql_literal(raw: &str, is_numeric: bool) -> String {
    if is_numeric {
        let cleaned = raw.trim().replace(',', "");
        if !cleaned.is_empty()
            && cleaned
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite())
        {
            return cleaned;
        }
    }
    format!("'{}'", raw.replace('\'', "''"))
}

/// 构造单格标准 SQL WHERE 条件（如 `"amount" = 1280.50` / `"city" = '上海'` / `"remark" IS NULL`）
pub(crate) fn build_cell_sql_predicate(
    col_name: &str,
    val: Option<&str>,
    is_numeric: bool,
) -> String {
    let qcol = quote_sql_ident(col_name);
    match val {
        None => format!("{} IS NULL", qcol),
        Some(raw) => format!("{} = {}", qcol, format_sql_literal(raw, is_numeric)),
    }
}

/// 构造多行选区的去重 SQL `IN (...)` 条件（自动保序去重，并与 NULL 优雅合并为 `(... IN (...) OR ... IS NULL)`）
pub(crate) fn build_selection_sql_in_clause(
    col_name: &str,
    vals: &[Option<String>],
    is_numeric: bool,
) -> String {
    let qcol = quote_sql_ident(col_name);
    let mut seen = HashSet::new();
    let mut non_null_lits = Vec::new();
    let mut has_null = false;

    for v in vals {
        match v {
            None => has_null = true,
            Some(raw) => {
                let lit = format_sql_literal(raw, is_numeric);
                if seen.insert(lit.clone()) {
                    non_null_lits.push(lit);
                }
            }
        }
    }

    match (non_null_lits.len(), has_null) {
        (0, true) => format!("{} IS NULL", qcol),
        (0, false) => "1 = 0".to_string(),
        (1, false) => format!("{} = {}", qcol, non_null_lits[0]),
        (_, false) => format!("{} IN ({})", qcol, non_null_lits.join(", ")),
        (1, true) => format!("({} = {} OR {} IS NULL)", qcol, non_null_lits[0], qcol),
        (_, true) => format!(
            "({} IN ({}) OR {} IS NULL)",
            qcol,
            non_null_lits.join(", "),
            qcol
        ),
    }
}

/// 自动识别 JSON 对象或数组并美化缩进；普通文本原样返回（不把裸数字/布尔误判为 JSON）
pub(crate) fn format_cell_inspector_text(raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    let looks_json = (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if looks_json
        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed)
        && (parsed.is_object() || parsed.is_array())
        && let Ok(pretty) = serde_json::to_string_pretty(&parsed)
    {
        return (pretty, true);
    }
    (raw.to_string(), false)
}

impl AurryWorkspace {
    /// 打开单元格完整值透视弹窗（双击单元格或右键「查看完整内容」触发）
    pub(crate) fn open_cell_inspector(
        &mut self,
        col: &SheetColumn,
        row_number_1based: u64,
        val: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let is_null = val.is_none();
        self.folio.inspected_cell = Some(InspectedCellSnapshot {
            column_name: col.name.clone(),
            data_type: col.data_type.clone(),
            row_number_1based,
            raw_value: val.unwrap_or_default(),
            is_null,
            is_secret: col.sensitivity == SensitivityLevel::Secret,
        });
        cx.notify();
    }

    /// 关闭多表标签轨上的某个标签（若关闭的是当前聚焦表，自动无缝切至相邻活跃表）
    pub(crate) fn close_sheet_tab(
        &mut self,
        target: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self.folio.open_sheet_tabs.iter().position(|t| t == &target) else {
            return;
        };
        self.folio.open_sheet_tabs.remove(pos);
        if self.snapshot.focused_table.as_ref() == Some(&target) {
            let next_tab = if pos < self.folio.open_sheet_tabs.len() {
                self.folio.open_sheet_tabs.get(pos).cloned()
            } else {
                self.folio.open_sheet_tabs.last().cloned()
            };
            if let Some(next_t) = next_tab {
                self.open_table_from_folio(next_t, window, cx);
            } else {
                self.apply_action(
                    WorkbenchAction::SwitchStage(aurry_proto::SpatialStage::Folio),
                    "用户",
                    window,
                    cx,
                );
            }
        } else {
            cx.notify();
        }
    }

    /// 复制当前选区在指定列上的全部值，去重生成标准 SQL `IN (...)` 条件
    pub(crate) fn copy_column_selection_as_sql_in(
        &mut self,
        col_idx: usize,
        col_name: &str,
        is_numeric: bool,
        fallback_val: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let col_count = page.columns.len();
        let vals: Vec<Option<String>> =
            if let Some((r_min, r_max, _, _)) = self.normalized_selection_rect()
                && r_max > r_min
            {
                let end_r = r_max
                    .min((page.total_rows as usize).saturating_sub(1))
                    .min(r_min + 2_000);
                let mut out = Vec::with_capacity(end_r - r_min + 1);
                for global_r in r_min..=end_r {
                    if let Some(cell) = self.get_cached_cell(global_r as u64, col_idx, col_count) {
                        out.push(cell);
                    }
                }
                if out.is_empty() {
                    vec![fallback_val]
                } else {
                    out
                }
            } else {
                vec![fallback_val]
            };

        let sql = build_selection_sql_in_clause(col_name, &vals, is_numeric);
        let row_cnt = vals.len();
        cx.write_to_clipboard(ClipboardItem::new_string(sql));
        self.show_ephemeral_toast(
            format!("已复制 {} 行选区为 SQL IN 条件", row_cnt),
            cx,
        );
    }

    /// 数据表顶栏下方的 `30px` 多表穿梭标签轨（多表工作区零返航直切 + `+ 切表` 拼音检索浮层）
    pub(crate) fn render_sheet_tab_strip(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let total_tables = self.snapshot.folio_cards.len();
        if total_tables < 2 {
            return None;
        }
        let focused = self.snapshot.focused_table.as_ref();
        let mut tabs = self.folio.open_sheet_tabs.clone();
        if tabs.is_empty()
            && let Some(f) = focused
        {
            tabs.push(f.clone());
        }
        let switcher_open = self.folio.quick_switcher_open;
        let tab_count = tabs.len();

        Some(
            div()
                .w_full()
                .h(px(30.0))
                .flex_shrink_0()
                .px(px(10.0))
                .bg(pal.surface_subtle)
                .border_b_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .children(tabs.into_iter().enumerate().map(|(idx, tref)| {
                            let is_active = focused == Some(&tref);
                            let is_view = tref.is_view;
                            let tref_open = tref.clone();
                            let tref_close = tref.clone();
                            let full_tip = if tref.is_external {
                                format!("{}.{}.{}", tref.catalog, tref.schema, tref.name)
                            } else if tref.schema == "main" {
                                tref.name.clone()
                            } else {
                                format!("{}.{}", tref.schema, tref.name)
                            };
                            let tab_grp = SharedString::from(format!("stab-{}", idx));
                            let tab_grp_x = tab_grp.clone();

                            div()
                                .id(("sheet-tab", idx))
                                .group(tab_grp)
                                .cursor_pointer()
                                .relative()
                                .h(px(24.0))
                                .max_w(px(192.0))
                                .px(px(8.5))
                                .rounded(px(6.0))
                                .when(is_active, |d| {
                                    d.bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border_strong)
                                        .text_color(pal.ink_primary)
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(!is_active, |d| {
                                    d.border_1()
                                        .border_color(gpui_kit::transparent_black())
                                        .text_color(pal.ink_muted)
                                        .hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .text_color(pal.ink_primary)
                                        })
                                })
                                .tooltip(move |w, cx| {
                                    Tooltip::new(full_tip.clone()).build(w, cx)
                                })
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    if this.snapshot.focused_table.as_ref() != Some(&tref_open) {
                                        this.open_table_from_folio(tref_open.clone(), win, cx);
                                    }
                                }))
                                .when(is_active, |d| {
                                    d.child(
                                        div()
                                            .size(px(5.5))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(if is_view { pal.pulse } else { pal.accent }),
                                    )
                                })
                                .when(!is_active, |d| {
                                    d.child(vec_icon(
                                        if is_view {
                                            IconName::Eye
                                        } else {
                                            IconName::Table2
                                        },
                                        11.0,
                                        pal.ink_faint,
                                    ))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(ts.micro)
                                        .child(tref.name),
                                )
                                .when(tab_count > 1, |d| {
                                    d.child(
                                        div()
                                            .id(("sheet-tab-close", idx))
                                            .cursor_pointer()
                                            .flex_shrink_0()
                                            .size(px(15.0))
                                            .rounded(px(4.0))
                                            .when(!is_active, |el| {
                                                el.opacity(0.0)
                                                    .group_hover(tab_grp_x, |s| s.opacity(1.0))
                                            })
                                            .hover(|s| s.bg(pal.surface_subtle))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                cx.stop_propagation();
                                                this.close_sheet_tab(tref_close.clone(), win, cx);
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(vec_icon(IconName::X, 9.5, pal.ink_muted)),
                                    )
                                })
                        })),
                )
                // 右端双表对账 + 瞬时拼音切表胶囊按钮组
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .id("sheet-open-diff-btn")
                                .cursor_pointer()
                                .h(px(22.0))
                                .px(px(7.5))
                                .rounded(px(6.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .hover(|s| {
                                    s.bg(pal.accent_soft)
                                        .border_color(pal.accent_border)
                                        .text_color(pal.accent)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .tooltip(|w, cx| {
                                    Tooltip::new("将当前表与库中另一张表按主键极速对账")
                                        .build(w, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_table_diff_modal(None, None, cx);
                                }))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .child(vec_icon(
                                    IconName::GitCompareArrows,
                                    10.5,
                                    pal.accent,
                                ))
                                .child("对账"),
                        )
                        .child(
                            div()
                                .id("sheet-quick-switcher-btn")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(px(22.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .bg(if switcher_open {
                            pal.accent_soft
                        } else {
                            pal.surface
                        })
                        .border_1()
                        .border_color(if switcher_open {
                            pal.accent_border
                        } else {
                            pal.border
                        })
                        .hover(|s| {
                            s.bg(pal.accent_soft)
                                .border_color(pal.accent_border)
                                .text_color(pal.accent)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .tooltip(|w, cx| {
                            Tooltip::new("不离开数据表，按表名/列名/拼音瞬时切表").build(w, cx)
                        })
                        .on_click(cx.listener(|this, _, win, cx| {
                            this.folio.quick_switcher_open = !this.folio.quick_switcher_open;
                            if this.folio.quick_switcher_open {
                                this.folio.quick_switcher_input.update(cx, |s, cx| {
                                    s.set_value("", win, cx);
                                    s.focus(win, cx);
                                });
                            }
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if switcher_open {
                            pal.accent
                        } else {
                            pal.ink_secondary
                        })
                        .child(vec_icon(
                            IconName::Plus,
                            10.5,
                            if switcher_open {
                                pal.accent
                            } else {
                                pal.ink_muted
                            },
                        ))
                        .child("切表")
                        .child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child(format!("{}", total_tables)),
                        ),
                ),
            ),
        )
    }

    /// 瞬时拼音切表浮层（支持搜表名、分区名、业务备注与全量列名，置顶表自动靠前）
    pub(crate) fn render_sheet_quick_switcher_popover(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let q = self
            .folio
            .quick_switcher_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let focused = self.snapshot.focused_table.as_ref();

        let mut cards: Vec<FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| {
                q.is_empty()
                    || matches_pinyin_text(&c.table_ref.name, &q)
                    || matches_pinyin_text(&c.table_ref.schema, &q)
                    || c.user_note
                        .as_deref()
                        .is_some_and(|n| matches_pinyin_text(n, &q))
                    || c.columns.iter().any(|col| matches_pinyin_text(&col.name, &q))
            })
            .cloned()
            .collect();
        cards.sort_by(|a, b| b.is_pinned.cmp(&a.is_pinned));
        let match_cnt = cards.len();
        let total_cnt = self.snapshot.folio_cards.len();

        div()
            .id("sheet-qs-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.folio.quick_switcher_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("sheet-qs-panel")
                    .occlude()
                    .absolute()
                    .top(px(34.0))
                    .right(px(12.0))
                    .w(px(372.0))
                    .max_h(px(430.0))
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(pal.glass_hud)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(render_precision_search_box(
                        "sheet-qs-search",
                        &self.folio.quick_switcher_input,
                        pal.accent,
                        if q.is_empty() {
                            Some(format!("{} 张表", total_cnt))
                        } else {
                            Some(format!("{}/{}", match_cnt, total_cnt))
                        },
                        pal,
                        ts,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(64.0))
                            .max_h(px(340.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("sheet-qs-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .when(cards.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py(px(28.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_muted)
                                                .child("未找到匹配的数据表或列名"),
                                        )
                                    })
                                    .children(cards.into_iter().enumerate().map(|(i, card)| {
                                        let is_cur = focused == Some(&card.table_ref);
                                        let is_open =
                                            self.folio.open_sheet_tabs.contains(&card.table_ref);
                                        let tref = card.table_ref.clone();
                                        let col_hit = first_matching_column_name(&card, &q);
                                        let tip = format_full_table_tooltip(&card);

                                        div()
                                            .id(("sheet-qs-row", i))
                                            .cursor_pointer()
                                            .px(px(9.0))
                                            .py(px(7.0))
                                            .rounded(px(8.0))
                                            .bg(if is_cur {
                                                pal.accent_soft
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(tip.clone()).build(w, cx)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.folio.quick_switcher_open = false;
                                                this.open_table_from_folio(tref.clone(), win, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.5))
                                                    .child(vec_icon(
                                                        if card.table_ref.is_view {
                                                            IconName::Eye
                                                        } else {
                                                            IconName::Table2
                                                        },
                                                        12.5,
                                                        if is_cur {
                                                            pal.accent
                                                        } else if card.table_ref.is_view {
                                                            pal.pulse
                                                        } else {
                                                            pal.ink_muted
                                                        },
                                                    ))
                                                    .when(card.is_pinned, |d| {
                                                        d.child(vec_icon(
                                                            IconName::Pin,
                                                            10.5,
                                                            pal.amber_warn,
                                                        ))
                                                    })
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.caption)
                                                            .font_weight(if is_cur {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::MEDIUM
                                                            })
                                                            .text_color(if is_cur {
                                                                pal.accent
                                                            } else {
                                                                pal.ink_primary
                                                            })
                                                            .child(card.table_ref.name.clone()),
                                                    )
                                                    .when_some(col_hit, |d, cm| {
                                                        d.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .px(px(4.5))
                                                                .py(px(0.5))
                                                                .rounded(px(4.0))
                                                                .bg(pal.accent_soft)
                                                                .text_size(px(9.5))
                                                                .text_color(pal.accent)
                                                                .child(format!("列:{}", cm)),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .when(is_open && !is_cur, |d| {
                                                        d.child(
                                                            div()
                                                                .size(px(5.0))
                                                                .rounded_full()
                                                                .bg(pal.jade_ok),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .font_features(tabular_nums())
                                                            .text_size(px(10.0))
                                                            .text_color(pal.ink_faint)
                                                            .child(format!(
                                                                "{} · {}列",
                                                                format_cn_table_rows(
                                                                    card.row_count,
                                                                    card.table_ref.is_view
                                                                ),
                                                                card.column_count
                                                            )),
                                                    ),
                                            )
                                    })),
                            ),
                    ),
            )
    }

    /// 分析师级单元格右键菜单（查看完整值/JSON + 复制格/行 + 一键等值/排除筛选 + 复制 SQL 条件 / 多行 IN 条件）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_sheet_cell_context_menu(
        menu: PopupMenu,
        view_entity: Entity<Self>,
        col: SheetColumn,
        col_idx: usize,
        global_r_u64: u64,
        ctx_val: Option<String>,
        has_multi_row_sel: bool,
    ) -> PopupMenu {
        let v_insp = view_entity.clone();
        let col_insp = col.clone();
        let val_insp = ctx_val.clone();

        let v_copy = view_entity.clone();
        let txt_copy = ctx_val.clone().unwrap_or_default();

        let v_row = view_entity.clone();

        let v_eq = view_entity.clone();
        let c_eq = col.name.clone();
        let val_eq = ctx_val.clone();

        let v_ne = view_entity.clone();
        let c_ne = col.name.clone();
        let val_ne = ctx_val.clone();

        let v_sql = view_entity.clone();
        let c_sql = col.name.clone();
        let num_sql = col.is_numeric;
        let val_sql = ctx_val.clone();

        let mut m = menu
            .item(
                PopupMenuItem::new("查看完整单元格内容")
                    .icon(IconName::Maximize2)
                    .on_click(move |_, _, cx| {
                        let c = col_insp.clone();
                        let v = val_insp.clone();
                        v_insp.update(cx, |this, cx| {
                            this.open_cell_inspector(&c, global_r_u64 + 1, v, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("复制单元格")
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(txt_copy.clone()));
                        v_copy.update(cx, |this, cx| {
                            this.flash_copied_cell(global_r_u64 as usize, col_idx, cx);
                            this.show_ephemeral_toast("已复制单元格内容", cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("复制整行数据")
                    .icon(IconName::Table2)
                    .on_click(move |_, _, cx| {
                        v_row.update(cx, |this, cx| {
                            this.copy_entire_row(global_r_u64, cx);
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("仅筛选此值 (=)")
                    .icon(IconName::Funnel)
                    .on_click(move |_, win, cx| {
                        let expr_opt = build_cell_filter_expr(val_eq.as_deref(), false);
                        v_eq.update(cx, |this, cx| {
                            if let Some(expr) = expr_opt {
                                this.apply_action(
                                    WorkbenchAction::SetColumnFilter {
                                        column: c_eq.clone(),
                                        expression: Some(expr),
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            } else {
                                this.show_ephemeral_toast(
                                    "空字符串请通过列头漏斗或 SQL 筛选",
                                    cx,
                                );
                            }
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("排除此值 (!=)")
                    .icon(IconName::FunnelX)
                    .on_click(move |_, win, cx| {
                        let expr_opt = build_cell_filter_expr(val_ne.as_deref(), true);
                        v_ne.update(cx, |this, cx| {
                            if let Some(expr) = expr_opt {
                                this.apply_action(
                                    WorkbenchAction::SetColumnFilter {
                                        column: c_ne.clone(),
                                        expression: Some(expr),
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            } else {
                                this.show_ephemeral_toast(
                                    "空字符串请通过列头漏斗或 SQL 筛选",
                                    cx,
                                );
                            }
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("复制为 SQL 条件")
                    .icon(IconName::CodeXml)
                    .on_click(move |_, _, cx| {
                        let pred = build_cell_sql_predicate(&c_sql, val_sql.as_deref(), num_sql);
                        cx.write_to_clipboard(ClipboardItem::new_string(pred.clone()));
                        v_sql.update(cx, |this, cx| {
                            let preview: String = pred.chars().take(42).collect();
                            this.show_ephemeral_toast(format!("已复制 SQL：{}", preview), cx);
                        });
                    }),
            );

        if has_multi_row_sel {
            let v_in = view_entity;
            let c_in = col.name;
            let num_in = col.is_numeric;
            let val_in = ctx_val;
            m = m.item(
                PopupMenuItem::new("复制选区本列为 SQL IN (…)")
                    .icon(IconName::CodeXml)
                    .on_click(move |_, _, cx| {
                        v_in.update(cx, |this, cx| {
                            this.copy_column_selection_as_sql_in(
                                col_idx,
                                &c_in,
                                num_in,
                                val_in.clone(),
                                cx,
                            );
                        });
                    }),
            );
        }
        m
    }

    /// 单元格完整值透视玻璃弹窗（支持超长中文备注、JSON 自动缩进格式化、字符/字节度量与一键复制）
    pub(crate) fn render_sheet_cell_inspector_modal(
        &self,
        cell: &InspectedCellSnapshot,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (display_text, is_pretty_json) = if cell.is_null {
            (String::new(), false)
        } else {
            format_cell_inspector_text(&cell.raw_value)
        };
        let char_count = cell.raw_value.chars().count();
        let byte_count = cell.raw_value.len();
        let raw_copy = cell.raw_value.clone();
        let pretty_copy = display_text.clone();
        let is_null = cell.is_null;

        div()
            .id("cell-insp-scrim")
            .absolute()
            .inset_0()
            .bg(pal.scrim())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.folio.inspected_cell = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("cell-insp-modal")
                    .occlude()
                    .w(px(660.0))
                    .max_w(px(760.0))
                    .max_h(px(520.0))
                    .rounded(px(14.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // 顶栏：列名 + 行号 + 类型 + 密级 / JSON 徽标 + 关闭键
                    .child(
                        div()
                            .px(px(16.0))
                            .py(px(12.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(IconName::Maximize2, 13.5, pal.accent))
                                    .child(
                                        div()
                                            .max_w(px(260.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(cell.column_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.5))
                                            .py(px(1.5))
                                            .rounded(px(5.0))
                                            .bg(pal.surface_subtle)
                                            .font_features(tabular_nums())
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_muted)
                                            .child(format!("第 {} 行", cell.row_number_1based)),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.5))
                                            .py(px(1.5))
                                            .rounded(px(5.0))
                                            .bg(pal.surface_subtle)
                                            .font_family(mono_font_family())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child(cell.data_type.clone()),
                                    )
                                    .when(is_pretty_json, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.5))
                                                .py(px(1.5))
                                                .rounded(px(5.0))
                                                .bg(pal.jade_soft)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.jade_ok)
                                                .child("JSON 已格式化"),
                                        )
                                    })
                                    .when(cell.is_secret, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.5))
                                                .py(px(1.5))
                                                .rounded(px(5.0))
                                                .bg(pal.amber_soft)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.amber_warn)
                                                .child("涉密列"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("cell-insp-close")
                                    .cursor_pointer()
                                    .size(px(26.0))
                                    .rounded(px(7.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|w, cx| Tooltip::new("关闭 (ESC)").build(w, cx))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.folio.inspected_cell = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.5, pal.ink_muted)),
                            ),
                    )
                    // 主体：等宽可滚动完整文本视图
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(140.0))
                            .max_h(px(370.0))
                            .p(px(16.0))
                            .bg(pal.surface)
                            .flex()
                            .flex_col()
                            .child(if is_null {
                                div()
                                    .py(px(36.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .px(px(10.0))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .bg(pal.surface_subtle)
                                            .font_family(mono_font_family())
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_faint)
                                            .child("NULL（空值）"),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .id("cell-insp-body-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .font_family(mono_font_family())
                                    .text_size(ts.body)
                                    .line_height(relative(1.55))
                                    .text_color(pal.ink_primary)
                                    .child(display_text)
                                    .into_any_element()
                            }),
                    )
                    // 底栏：字符/字节度量 + 一键复制按钮组
                    .child(
                        div()
                            .px(px(16.0))
                            .py(px(10.0))
                            .border_t_1()
                            .border_color(pal.hairline)
                            .bg(pal.surface_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(if is_null {
                                        "空值（NULL）".to_string()
                                    } else {
                                        format!("{} 字符 · {} 字节", char_count, byte_count)
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(is_pretty_json, |d| {
                                        d.child(
                                            div()
                                                .id("cell-insp-copy-pretty")
                                                .cursor_pointer()
                                                .h(px(28.0))
                                                .px(px(11.0))
                                                .rounded(px(7.0))
                                                .bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.border_strong)
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .border_color(pal.accent_border)
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_primary)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            pretty_copy.clone(),
                                                        ),
                                                    );
                                                    this.show_ephemeral_toast(
                                                        "已复制格式化 JSON",
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::Copy,
                                                    11.0,
                                                    pal.jade_ok,
                                                ))
                                                .child("复制格式化 JSON"),
                                        )
                                    })
                                    .when(!is_null, |d| {
                                        d.child(
                                            div()
                                                .id("cell-insp-copy-raw")
                                                .cursor_pointer()
                                                .h(px(28.0))
                                                .px(px(12.0))
                                                .rounded(px(7.0))
                                                .bg(pal.accent)
                                                .hover(|s| s.opacity(0.92))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(ts.micro)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_fg)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            raw_copy.clone(),
                                                        ),
                                                    );
                                                    this.show_ephemeral_toast(
                                                        "已复制完整单元格内容",
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::Copy,
                                                    11.5,
                                                    pal.accent_fg,
                                                ))
                                                .child("复制完整内容"),
                                        )
                                    }),
                            ),
                    ),
            )
    }

    /// 表格导出浮窗直连「导出工作台」精调桥接行（预选当前表，一键进入三区导出工作台）
    pub(crate) fn render_sheet_export_studio_bridge_row(
        &self,
        table: TableRef,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .child(div().my(px(3.0)).h(px(1.0)).w_full().bg(pal.hairline))
            .child(
                div()
                    .id("exp-sheet-open-studio")
                    .cursor_pointer()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .hover(|s| s.bg(pal.accent_soft))
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.io.export_popover_open = false;
                        this.io.folio_export_selected.clear();
                        this.io.folio_export_selected.insert(table.clone());
                        this.io.export_inspected_table = Some(table.clone());
                        this.open_export_staging_stage(win, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent)
                            .child(vec_icon(IconName::ArrowUpFromLine, 12.0, pal.accent))
                            .child("在导出工作台精调导出"),
                    )
                    .child(vec_icon(IconName::ChevronRight, 11.5, pal.accent)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_cell_filter_expr, build_cell_sql_predicate, build_selection_sql_in_clause,
        format_cell_inspector_text,
    };

    #[test]
    fn cell_filter_expr_matches_duck_filter_grammar() {
        assert_eq!(build_cell_filter_expr(None, false).as_deref(), Some("null"));
        assert_eq!(build_cell_filter_expr(None, true).as_deref(), Some("!null"));
        assert_eq!(
            build_cell_filter_expr(Some("上海"), false).as_deref(),
            Some("=上海")
        );
        assert_eq!(
            build_cell_filter_expr(Some("1280.50"), true).as_deref(),
            Some("!=1280.50")
        );
        assert_eq!(build_cell_filter_expr(Some("   "), false), None);
    }

    #[test]
    fn cell_sql_predicate_and_in_clause_handle_quoting_numbers_and_nulls() {
        assert_eq!(
            build_cell_sql_predicate("amount", Some("1,280.50"), true),
            "\"amount\" = 1280.50"
        );
        assert_eq!(
            build_cell_sql_predicate("备注\"名", Some("O'Reilly"), false),
            "\"备注\"\"名\" = 'O''Reilly'"
        );
        assert_eq!(
            build_cell_sql_predicate("note", None, false),
            "\"note\" IS NULL"
        );

        let vals = vec![
            Some("北京".to_string()),
            Some("上海".to_string()),
            Some("北京".to_string()),
            None,
        ];
        assert_eq!(
            build_selection_sql_in_clause("city", &vals, false),
            "(\"city\" IN ('北京', '上海') OR \"city\" IS NULL)"
        );

        let nums = vec![Some("10".to_string()), Some("20".to_string())];
        assert_eq!(
            build_selection_sql_in_clause("id", &nums, true),
            "\"id\" IN (10, 20)"
        );
    }

    #[test]
    fn cell_inspector_pretty_prints_json_objects_and_arrays_only() {
        let (pretty, is_json) = format_cell_inspector_text(r#"{"dept":"研发","budget":500}"#);
        assert!(is_json);
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("\"dept\": \"研发\""));

        let (plain, is_json_num) = format_cell_inspector_text("12345");
        assert!(!is_json_num);
        assert_eq!(plain, "12345");

        let (plain_txt, is_json_txt) = format_cell_inspector_text("普通中文说明文本");
        assert!(!is_json_txt);
        assert_eq!(plain_txt, "普通中文说明文本");
    }
}
