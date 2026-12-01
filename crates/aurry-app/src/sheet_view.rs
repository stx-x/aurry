use std::ops::Range;
use std::sync::Arc;

use aurry_core::DEFAULT_SHEET_WINDOW;
use aurry_proto::{
    MutationKind, MutationPreview, SensitivityLevel, SheetColumn, SheetPage, SpatialStage,
    WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, visual_char_width};
use aurry_storage::quote_ident;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Editor;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sql_lsp::format_sql_standard;
use crate::ui_kit::{mono_font_family, render_keycap, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

pub(crate) const ROW_NUM_GUTTER_WIDTH: f32 = 64.0;
pub(crate) const BLOCK_ROWS: usize = DEFAULT_SHEET_WINDOW as usize;

impl AurryWorkspace {
    pub(crate) fn effective_col_width(
        &self,
        col: &SheetColumn,
        sample_rows: &[Vec<Option<String>>],
        col_idx: usize,
    ) -> f32 {
        if let Some(&custom) = self.col_widths.get(&col.name) {
            return custom.clamp(84.0, 580.0);
        }
        let mut max_w = visual_char_width(&col.name) + 6;
        for row in sample_rows.iter().take(32) {
            if let Some(Some(val)) = row.get(col_idx) {
                max_w = max_w.max(visual_char_width(val));
            }
        }
        ((max_w as f32) * 7.6 + 48.0).clamp(120.0, 320.0)
    }

    pub(crate) fn normalized_selection_rect(&self) -> Option<(usize, usize, usize, usize)> {
        let (r1, c1) = self.selection_anchor?;
        let (r2, c2) = self.selection_focus.unwrap_or((r1, c1));
        Some((r1.min(r2), r1.max(r2), c1.min(c2), c1.max(c2)))
    }

    /// O(1) 从多块内存缓存读取指定全局行（零锁竞争、零同步 SQL）
    pub(crate) fn get_cached_row(&self, global_row: usize) -> Option<&Vec<Option<String>>> {
        let block_idx = (global_row / BLOCK_ROWS) as u64;
        let in_block = global_row % BLOCK_ROWS;
        self.sheet_block_cache
            .get(&block_idx)
            .and_then(|rows| rows.get(in_block))
    }

    /// 异步后台预取缺失的 2,000 行数据块（含前后相邻块前瞻预取，彻底消灭滚动卡顿）
    pub(crate) fn schedule_missing_blocks(
        &mut self,
        vis_start: usize,
        vis_end: usize,
        total_rows: usize,
        cx: &mut Context<Self>,
    ) {
        if total_rows == 0 || vis_start >= total_rows {
            return;
        }
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };

        let first_block = (vis_start / BLOCK_ROWS) as u64;
        let last_block = (vis_end.saturating_sub(1) / BLOCK_ROWS) as u64;
        let max_block = (total_rows.saturating_sub(1) / BLOCK_ROWS) as u64;
        let lookahead_next = (last_block + 1).min(max_block);
        let lookahead_prev = first_block.saturating_sub(1);

        let mut candidates = Vec::with_capacity(5);
        for b in first_block..=last_block {
            candidates.push(b);
        }
        if !candidates.contains(&lookahead_next) {
            candidates.push(lookahead_next);
        }
        if !candidates.contains(&lookahead_prev) {
            candidates.push(lookahead_prev);
        }

        for block_idx in candidates {
            if self.sheet_block_cache.contains_key(&block_idx)
                || self.loading_blocks.contains(&block_idx)
            {
                continue;
            }
            self.loading_blocks.insert(block_idx);
            let epoch = self.sheet_epoch;
            let sql = page.sql.clone();
            let col_len = page.columns.len();
            let offset = block_idx * (BLOCK_ROWS as u64);
            let limit = BLOCK_ROWS as u64;
            let kernel = self.kernel.clone();

            cx.spawn(async move |this, cx| {
                let fetched = cx
                    .background_executor()
                    .spawn(async move {
                        kernel
                            .lock()
                            .fetch_sheet_block(&sql, col_len, offset, limit)
                    })
                    .await;

                let _ = this.update(cx, |this, cx| {
                    this.loading_blocks.remove(&block_idx);
                    if this.sheet_epoch != epoch {
                        return;
                    }
                    if let Ok(rows) = fetched {
                        if this.sheet_block_cache.len() >= 32
                            && let Some(&evict_key) = this
                                .sheet_block_cache
                                .keys()
                                .max_by_key(|&&k| k.abs_diff(block_idx))
                        {
                            this.sheet_block_cache.remove(&evict_key);
                        }
                        this.sheet_block_cache.insert(block_idx, Arc::new(rows));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn copy_selection_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let Some((r_min, r_max, c_min, c_max)) = self.normalized_selection_rect() else {
            return;
        };
        let end_r = r_max.min((page.total_rows as usize).saturating_sub(1));
        if r_min > end_r {
            return;
        }

        let mut lines = Vec::new();
        let mut copied_rows = 0usize;
        for global_r in r_min..=end_r.min(r_min + 5_000) {
            if let Some(row) = self.get_cached_row(global_r) {
                let mut cells = Vec::new();
                for c in c_min..=c_max.min(page.columns.len().saturating_sub(1)) {
                    let text = row
                        .get(c)
                        .and_then(|v| v.as_deref())
                        .unwrap_or("")
                        .replace(['\t', '\n'], " ");
                    cells.push(text);
                }
                lines.push(cells.join("\t"));
                copied_rows += 1;
            }
        }
        if copied_rows == 0 {
            return;
        }
        let cell_count = copied_rows * (c_max - c_min + 1);
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        self.partner_whisper = Some(format!("已复制选中的 {} 个单元格（TSV 格式）。", cell_count));
        cx.notify();
    }

    fn compute_selection_summary(&self, page: &SheetPage) -> Option<String> {
        let (r_min, r_max, c_min, c_max) = self.normalized_selection_rect()?;
        let count = (r_max - r_min + 1) * (c_max - c_min + 1);
        if count <= 1 {
            return None;
        }
        let mut num_count = 0usize;
        let mut num_sum = 0.0f64;

        for global_r in r_min..=r_max.min(r_min + 4_000) {
            if let Some(row) = self.get_cached_row(global_r) {
                for c in c_min..=c_max.min(page.columns.len().saturating_sub(1)) {
                    if let Some(Some(raw)) = row.get(c)
                        && let Ok(v) = raw.replace(',', "").parse::<f64>()
                    {
                        num_count += 1;
                        num_sum += v;
                    }
                }
            }
        }

        if num_count > 0 {
            let avg = num_sum / (num_count as f64);
            Some(format!(
                "已选 {} 格 · 合计 {:.2} · 均值 {:.2}",
                count, num_sum, avg
            ))
        } else {
            Some(format!("已选 {} 格", count))
        }
    }

    /// 单表账册态的一体化顶栏内容
    pub(crate) fn render_sheet_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_tables = self.snapshot.folio_cards.len();
        let (schema_prefix, table_title) = match &self.snapshot.focused_table {
            Some(t) if t.schema != "main" => (Some(t.schema.clone()), t.name.clone()),
            Some(t) => (None, t.name.clone()),
            None => (None, "即时查询结果".to_string()),
        };

        let page_opt = self.snapshot.sheet_page.as_ref();
        let has_pending_mut = self.snapshot.pending_mutation.is_some();

        let stats_badge = page_opt
            .map(|p| {
                format!(
                    "{} · {} 列 · {} ms",
                    format_cn_rows(p.total_rows),
                    p.columns.len(),
                    p.elapsed_ms
                )
            })
            .unwrap_or_default();

        let selection_summary = page_opt.and_then(|p| self.compute_selection_summary(p));

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.5))
                    .child(
                        div()
                            .id("sheet-back-to-folio")
                            .cursor_pointer()
                            .px(px(9.5))
                            .py(px(4.5))
                            .rounded(px(7.5))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| {
                                s.border_color(pal.accent_border)
                                    .bg(pal.surface_hover)
                                    .text_color(pal.accent)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::LayoutGrid, 12.5, pal.accent))
                            .child(format!("全部表 ({})", total_tables)),
                    )
                    .child(
                        div()
                            .text_color(pal.ink_faint)
                            .text_size(ts.caption)
                            .child("/"),
                    )
                    .when_some(schema_prefix, |el, sc| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.5))
                                .bg(pal.surface_subtle)
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(sc),
                        )
                    })
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(table_title),
                    )
                    .when(!stats_badge.is_empty(), |el| {
                        el.child(
                            div()
                                .pl(px(3.0))
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(stats_badge),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.5))
                    .when_some(selection_summary, |el, sel_txt| {
                        el.child(
                            div()
                                .px(px(10.5))
                                .py(px(3.5))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .font_features(tabular_nums())
                                .text_size(ts.caption)
                                .text_color(pal.accent)
                                .child(sel_txt)
                                .child(
                                    div()
                                        .id("copy-sel-btn")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_selection_to_clipboard(cx);
                                        }))
                                        .child(vec_icon(IconName::Copy, 11.0, pal.accent))
                                        .child("复制"),
                                ),
                        )
                    })
                    .when_some(
                        page_opt.and_then(|p| p.summary_tag.clone()),
                        |el, tag| {
                            el.child(
                                div()
                                    .px(px(10.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.caption)
                                    .child(vec_icon(IconName::Sparkles, 11.5, pal.accent))
                                    .child(
                                        div()
                                            .text_color(pal.ink_primary)
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(tag),
                                    )
                                    .when(self.snapshot.focused_table.is_some(), |d| {
                                        d.child(
                                            div()
                                                .id("reset-sheet-filter")
                                                .cursor_pointer()
                                                .pl(px(3.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.0))
                                                .text_color(pal.accent)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::ResetSheetToBaseTable,
                                                        "用户",
                                                        window,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::RotateCcw,
                                                    11.0,
                                                    pal.accent,
                                                ))
                                                .child("还原全表"),
                                        )
                                    }),
                            )
                        },
                    )
                    .when(self.snapshot.can_undo_mutation && !has_pending_mut, |el| {
                        el.child(
                            div()
                                .id("sheet-undo-mutation-btn")
                                .cursor_pointer()
                                .px(px(9.5))
                                .py(px(3.5))
                                .rounded_full()
                                .bg(pal.amber_soft)
                                .border_1()
                                .border_color(pal.amber_warn)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.amber_warn)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::UndoLastMutation,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.partner_whisper =
                                        Some("已无损撤回最近一次数据修改。".into());
                                }))
                                .child(vec_icon(IconName::Undo2, 11.5, pal.amber_warn))
                                .child("撤回修改"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .id("toggle-sql-pane")
                            .cursor_pointer()
                            .px(px(9.5))
                            .py(px(4.5))
                            .rounded(px(7.5))
                            .border_1()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .when(self.sql_pane_open, |d| {
                                d.bg(pal.accent_soft)
                                    .border_color(pal.accent_border)
                                    .text_color(pal.accent)
                            })
                            .when(!self.sql_pane_open, |d| {
                                d.bg(pal.surface)
                                    .border_color(pal.border)
                                    .text_color(pal.ink_secondary)
                                    .hover(|s| {
                                        s.border_color(pal.border_strong).bg(pal.surface_hover)
                                    })
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.sql_pane_open = !this.sql_pane_open;
                                if this.sql_pane_open {
                                    this.sql_editor.update(cx, |ed, cx| ed.focus(win, cx));
                                }
                                cx.notify();
                            }))
                            .child(vec_icon(
                                IconName::CodeXml,
                                13.0,
                                if self.sql_pane_open {
                                    pal.accent
                                } else {
                                    pal.ink_secondary
                                },
                            ))
                            .child("SQL 舱")
                            .child(render_keycap("⌘/", pal, ts)),
                    )
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    pub(crate) fn render_sheet_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let page_opt = self.snapshot.sheet_page.clone();
        let pending_mut = self.snapshot.pending_mutation.clone();

        let sql_panel = self.render_sql_chamber(pal, ts, cx).into_any_element();
        let grid_or_diff: AnyElement = if let Some(preview) = pending_mut.clone() {
            self.render_mutation_diff_stage(preview, pal, ts, cx)
                .into_any_element()
        } else if let Some(page) = page_opt.clone() {
            self.render_virtualized_sheet_grid(page, pal, ts, cx)
                .into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(pal.ink_muted)
                .child("尚未加载表数据")
                .into_any_element()
        };

        let inspector_visible = self.inspected_cell.is_some();
        let inspector_panel: AnyElement = match self.inspected_cell.clone() {
            Some((col_name, full_val)) => self
                .render_docked_cell_inspector(pal, ts, col_name, full_val, cx)
                .into_any_element(),
            None => div().size_full().into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().w_full().child(
                    v_resizable("sheet-sql-split").children([
                        resizable_panel()
                            .size(px(225.0))
                            .size_range(px(136.0)..px(480.0))
                            .flex_none()
                            .visible(self.sql_pane_open)
                            .child(sql_panel),
                        resizable_panel().child(
                            h_resizable("sheet-inspector-split").children([
                                resizable_panel().child(grid_or_diff),
                                resizable_panel()
                                    .size(px(320.0))
                                    .size_range(px(220.0)..px(540.0))
                                    .flex_none()
                                    .visible(inspector_visible)
                                    .child(inspector_panel),
                            ]),
                        ),
                    ]),
                ),
            )
            .when_some(page_opt.filter(|_| pending_mut.is_none()), |el, page| {
                el.child(self.render_sheet_status_footer(page, pal, ts, cx))
            })
    }

    /// 官方 Tree-sitter SQL + 原生 LSP 浮动补全 + 原生错误诊断 + `sqlformat` 专业工作舱
    fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected_sql = self.sql_editor.read(cx).selected_text().to_string();
        let has_selection = !selected_sql.trim().is_empty();

        let tbl_sql = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.qualified_sql())
            .unwrap_or_else(|| "表名".into());
        let first_col = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| p.columns.first())
            .map(|c| quote_ident(&c.name))
            .unwrap_or_else(|| "\"字段\"".into());

        let templates: [(&str, String); 4] = [
            (
                "条件筛选",
                format!(
                    "SELECT *\nFROM {}\nWHERE {} IS NOT NULL\nLIMIT 200;",
                    tbl_sql, first_col
                ),
            ),
            (
                "分组汇总",
                format!(
                    "SELECT {}, COUNT(*) AS 笔数\nFROM {}\nGROUP BY {}\nORDER BY 笔数 DESC;",
                    first_col, tbl_sql, first_col
                ),
            ),
            ("全表画像", format!("SUMMARIZE SELECT * FROM {};", tbl_sql)),
            (
                "查重核验",
                format!(
                    "SELECT {}, COUNT(*) AS 重复次数\nFROM {}\nGROUP BY {}\nHAVING COUNT(*) > 1\nORDER BY 重复次数 DESC;",
                    first_col, tbl_sql, first_col
                ),
            ),
        ];

        let history_len = self.sql_history.len();

        div()
            .size_full()
            .bg(pal.surface_subtle)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            // 1. 顶部工具栏
            .child(
                div()
                    .h(px(36.0))
                    .w_full()
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .id("run-sql-btn")
                                    .cursor_pointer()
                                    .px(px(11.5))
                                    .py(px(4.0))
                                    .rounded(px(6.5))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_color(gpui_kit::white())
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run_sql_editor_contents(window, cx);
                                    }))
                                    .child(vec_icon(IconName::Play, 11.5, gpui_kit::white()))
                                    .child(if has_selection {
                                        "运行选中  ⌘↵"
                                    } else {
                                        "运行 SQL  ⌘↵"
                                    }),
                            )
                            .child(
                                div()
                                    .id("fmt-sql-btn")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(6.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border).text_color(pal.accent)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.sql_editor.update(cx, |ed, cx| {
                                            let formatted =
                                                format_sql_standard(&ed.value().to_string());
                                            ed.set_value(formatted, win, cx);
                                            ed.focus(win, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::WandSparkles, 11.5, pal.accent))
                                    .child("格式化"),
                            )
                            .child(div().h(px(13.0)).w(px(1.0)).bg(pal.border).mx(px(2.0)))
                            .children(templates.into_iter().enumerate().map(|(i, (lbl, tpl))| {
                                div()
                                    .id(("sql-tpl", i))
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.5))
                                    .rounded(px(5.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border).text_color(pal.accent)
                                    })
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let code = tpl.clone();
                                        this.sql_editor.update(cx, |ed, cx| {
                                            ed.set_value(code, win, cx);
                                            ed.focus(win, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("敲拼音首字母（如 sfje）自动弹出补全 · ⌘F 查找"),
                            )
                            .child(
                                div()
                                    .id("sql-history-toggle")
                                    .cursor_pointer()
                                    .px(px(8.5))
                                    .py(px(3.5))
                                    .rounded(px(6.0))
                                    .bg(if self.sql_history_open {
                                        pal.accent_soft
                                    } else {
                                        pal.surface
                                    })
                                    .border_1()
                                    .border_color(if self.sql_history_open {
                                        pal.accent_border
                                    } else {
                                        pal.border
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.micro)
                                    .text_color(if self.sql_history_open {
                                        pal.accent
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sql_history_open = !this.sql_history_open;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::Clock, 11.5, pal.ink_muted))
                                    .child(format!("历史 ({})", history_len)),
                            )
                            .child(
                                div()
                                    .id("sql-copy-btn")
                                    .cursor_pointer()
                                    .px(px(8.5))
                                    .py(px(3.5))
                                    .rounded(px(6.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let code = this.sql_editor.read(cx).value().to_string();
                                        cx.write_to_clipboard(ClipboardItem::new_string(code));
                                        this.partner_whisper =
                                            Some("已复制当前 SQL 脚本。".into());
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::Copy, 11.5, pal.ink_muted))
                                    .child("复制"),
                            )
                            .child(
                                div()
                                    .id("sql-close-btn")
                                    .cursor_pointer()
                                    .p(px(4.0))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sql_pane_open = false;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                            ),
                    ),
            )
            // 2. 历史查询抽屉（按需展开）
            .when(self.sql_history_open && !self.sql_history.is_empty(), |el| {
                let hist = self.sql_history.clone();
                el.child(
                    div()
                        .max_h(px(92.0))
                        .w_full()
                        .px(px(16.0))
                        .py(px(5.0))
                        .bg(pal.surface)
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex_shrink_0()
                        .overflow_y_scrollbar()
                        .flex()
                        .flex_col()
                        .gap(px(2.5))
                        .children(hist.into_iter().rev().take(12).enumerate().map(|(i, h_sql)| {
                            let one_line = h_sql.replace('\n', " ");
                            div()
                                .id(("sql-hist-row", i))
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(3.5))
                                .rounded(px(5.0))
                                .hover(|s| s.bg(pal.accent_soft))
                                .font_family(mono_font_family())
                                .text_size(ts.micro)
                                .text_color(pal.ink_secondary)
                                .overflow_hidden()
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    let restore = h_sql.clone();
                                    this.sql_editor.update(cx, |ed, cx| {
                                        ed.set_value(restore, win, cx);
                                        ed.focus(win, cx);
                                    });
                                    this.sql_history_open = false;
                                    cx.notify();
                                }))
                                .child(one_line)
                        })),
                )
            })
            // 3. 原生 Tree-sitter SQL Editor 主体（自带行号、语法折叠、LSP 浮动补全、⌘F 搜索与波浪线错误诊断）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .font_family(mono_font_family())
                            .child(
                                Editor::new(&self.sql_editor)
                                    .h(relative(1.0))
                                    .bordered(true),
                            ),
                    )
                    .when_some(self.last_sql_error.clone(), |el, err_msg| {
                        el.child(
                            div()
                                .px(px(11.0))
                                .py(px(5.0))
                                .rounded(px(6.5))
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .text_size(ts.micro)
                                .text_color(pal.cinnabar_danger)
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(vec_icon(
                                            IconName::TriangleAlert,
                                            13.0,
                                            pal.cinnabar_danger,
                                        ))
                                        .child(err_msg),
                                )
                                .child(
                                    div()
                                        .id("dismiss-sql-err")
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.last_sql_error = None;
                                            cx.notify();
                                        }))
                                        .child(vec_icon(IconName::X, 12.5, pal.cinnabar_danger)),
                                ),
                        )
                    }),
            )
    }

    /// 原地修改预演审阅视图（配备双向滚动条）
    fn render_mutation_diff_stage(
        &self,
        preview: MutationPreview,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kind_label = match preview.kind {
            MutationKind::Update => format!(
                "变更预演：即将更新《{}》中的 {} 行数据（尚未写入原表）",
                preview.target_table.name, preview.updated_rows
            ),
            MutationKind::Delete => format!(
                "删除预演：即将从《{}》移除 {} 行数据（尚未生效，请审阅）",
                preview.target_table.name, preview.deleted_rows
            ),
        };

        let suggested_new_table = format!("{}_修改版", preview.target_table.name);
        let cols = preview.columns.clone();
        let diff_rows = preview.diff_rows.clone();
        let row_count = diff_rows.len();

        let empty_sample: Vec<Vec<Option<String>>> = Vec::new();
        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| (self.effective_col_width(c, &empty_sample, i) + 28.0).clamp(132.0, 360.0))
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();

        let cols_for_rows = cols.clone();
        let widths_for_rows = col_px_widths.clone();
        let h_handle_for_rows = self.diff_h_scroll_handle.clone();
        let sb_size = Scrollbar::width();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(20.0))
                    .py(px(10.0))
                    .bg(pal.amber_soft)
                    .border_b_1()
                    .border_color(pal.amber_warn)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(vec_icon(
                                IconName::GitCompareArrows,
                                16.0,
                                pal.amber_warn,
                            ))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(kind_label),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(format!("{} ms", preview.elapsed_ms)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("diff-cancel-btn")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.border_color(pal.border_strong))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CancelPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.partner_whisper =
                                            Some("已放弃本次修改预演，原表分毫未动。".into());
                                    }))
                                    .child(vec_icon(IconName::X, 12.5, pal.ink_secondary))
                                    .child("放弃"),
                            )
                            .child(
                                div()
                                    .id("diff-save-as-new-btn")
                                    .cursor_pointer()
                                    .px(px(12.5))
                                    .py(px(5.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.bg(pal.accent_soft))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let tbl_name = suggested_new_table.clone();
                                        this.apply_action(
                                            WorkbenchAction::MaterializePendingMutationAsTable {
                                                new_name: tbl_name.clone(),
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.partner_whisper = Some(format!(
                                            "已将修改另存为新表《{}》，原表丝毫无损。",
                                            tbl_name
                                        ));
                                    }))
                                    .child(vec_icon(IconName::TableProperties, 13.0, pal.accent))
                                    .child("另存为新表"),
                            )
                            .child(
                                div()
                                    .id("diff-commit-btn")
                                    .cursor_pointer()
                                    .px(px(13.5))
                                    .py(px(5.0))
                                    .rounded(px(7.5))
                                    .bg(pal.jade_ok)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gpui_kit::white())
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CommitPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.partner_whisper =
                                            Some("修改已正式生效，并已生成会话撤回点。".into());
                                    }))
                                    .child(vec_icon(IconName::Check, 13.0, gpui_kit::white()))
                                    .child("确认生效"),
                            ),
                    ),
            )
            .child(if row_count == 0 {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(pal.ink_muted)
                    .child("该语句未命中任何需要变更的数据行（0 行受影响）。")
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .bg(pal.surface)
                    .flex()
                    .flex_col()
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
                                    .child("原行号"),
                            )
                            .child(
                                div()
                                    .id("diff-head-hscroll")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_x_scroll()
                                    .track_scroll(&self.diff_h_scroll_handle)
                                    .child(
                                        div()
                                            .w(px(cols_total_w))
                                            .h_full()
                                            .flex()
                                            .children(cols.iter().enumerate().map(|(i, col)| {
                                                div()
                                                    .w(px(col_px_widths[i]))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .px(px(12.0))
                                                    .border_r_1()
                                                    .border_color(pal.border)
                                                    .flex()
                                                    .items_center()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child(col.name.clone())
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .pr(sb_size)
                            .pb(sb_size)
                            .child(
                                uniform_list(
                                    "sheet-diff-virtual-list",
                                    row_count,
                                    move |range: Range<usize>, _win, _cx| {
                                        let sx = h_handle_for_rows.offset().x;
                                        range
                                            .map(|idx| {
                                                let drow = &diff_rows[idx];
                                                let is_del = drow.is_deleted;
                                                div()
                                                    .h(ts.row_height)
                                                    .w_full()
                                                    .border_b_1()
                                                    .border_color(pal.hairline)
                                                    .bg(if is_del {
                                                        pal.cinnabar_soft
                                                    } else {
                                                        pal.surface
                                                    })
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
                                                            .font_features(tabular_nums())
                                                            .text_size(ts.micro)
                                                            .text_color(if is_del {
                                                                pal.cinnabar_danger
                                                            } else {
                                                                pal.ink_muted
                                                            })
                                                            .child(drow.ordinal.to_string()),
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
                                                                            .map(|(c_i, col)| {
                                                                                let cell =
                                                                                    &drow.cells[c_i];
                                                                                let w =
                                                                                    widths_for_rows
                                                                                        [c_i];
                                                                                let old_txt = cell
                                                                                    .old_val
                                                                                    .clone()
                                                                                    .unwrap_or_else(
                                                                                        || {
                                                                                            "—".into()
                                                                                        },
                                                                                    );
                                                                                let new_txt = cell
                                                                                    .new_val
                                                                                    .clone()
                                                                                    .unwrap_or_else(
                                                                                        || {
                                                                                            "—".into()
                                                                                        },
                                                                                    );
                                                                                div()
                                                                                    .w(px(w))
                                                                                    .h_full()
                                                                                    .flex_shrink_0()
                                                                                    .px(px(11.0))
                                                                                    .border_r_1()
                                                                                    .border_color(
                                                                                        pal.hairline,
                                                                                    )
                                                                                    .when(
                                                                                        cell.changed,
                                                                                        |d| {
                                                                                            d.bg(pal
                                                                                                .jade_soft)
                                                                                        },
                                                                                    )
                                                                                    .overflow_hidden()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .gap(px(5.0))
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
                                                                                        if is_del {
                                                                                            div()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.cinnabar_danger)
                                                                                                .child(old_txt)
                                                                                                .into_any_element()
                                                                                        } else if cell.changed {
                                                                                            div()
                                                                                                .flex()
                                                                                                .items_center()
                                                                                                .gap(px(5.0))
                                                                                                .child(
                                                                                                    div()
                                                                                                        .text_size(ts.caption)
                                                                                                        .text_color(pal.ink_muted)
                                                                                                        .child(old_txt),
                                                                                                )
                                                                                                .child(vec_icon(
                                                                                                    IconName::ArrowRight,
                                                                                                    11.0,
                                                                                                    pal.jade_ok,
                                                                                                ))
                                                                                                .child(
                                                                                                    div()
                                                                                                        .text_size(ts.cell)
                                                                                                        .font_weight(FontWeight::SEMIBOLD)
                                                                                                        .text_color(pal.jade_ok)
                                                                                                        .child(new_txt),
                                                                                                )
                                                                                                .into_any_element()
                                                                                        } else {
                                                                                            div()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.ink_secondary)
                                                                                                .child(old_txt)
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
                                .track_scroll(&self.diff_scroll_handle)
                                .size_full(),
                            ),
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
                                Scrollbar::vertical(&self.diff_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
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
                                Scrollbar::horizontal(&self.diff_h_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    .into_any_element()
            })
    }

    /// 120 FPS 百万行虚拟数据账册（固定左侧行号列 + 固定顶部列头 + 常驻可拖拽纵横双滚动条 + 2,000 行异步分块预取缓存）
    fn render_virtualized_sheet_grid(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cols = page.columns.clone();
        let total_rows = page.total_rows as usize;
        let sort_state = page.sort_state.clone();
        let focused_tbl = self.snapshot.focused_table.clone();

        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| self.effective_col_width(c, &page.rows, i))
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();
        let sb_size = Scrollbar::width();

        let view_for_hdr = cx.entity();
        let header_cells: Vec<AnyElement> = cols
            .iter()
            .enumerate()
            .map(|(c_idx, col)| {
                let col_w = col_px_widths[c_idx];
                let col_name = col.name.clone();
                let col_for_sort = col.name.clone();
                let col_for_sens = col.name.clone();
                let col_for_resize = col.name.clone();
                let col_ctx = col.name.clone();
                let tbl_for_sens = focused_tbl.clone();
                let tbl_ctx = focused_tbl.clone();
                let vh = view_for_hdr.clone();

                let focused = self.focused_column.as_deref() == Some(col.name.as_str());
                let cur_sort_desc = sort_state
                    .as_ref()
                    .filter(|s| s.column == col.name)
                    .map(|s| s.descending);

                let next_desc = match cur_sort_desc {
                    None => col.is_numeric,
                    Some(desc) => !desc,
                };
                let next_sens = col.sensitivity.cycle_next();

                div()
                    .id(("sheet-col-hdr", c_idx))
                    .relative()
                    .cursor_pointer()
                    .w(px(col_w))
                    .h_full()
                    .flex_shrink_0()
                    .pl(px(11.0))
                    .pr(px(13.0))
                    .border_r_1()
                    .border_color(pal.border)
                    .when(focused, |d| d.bg(pal.accent_soft))
                    .when(!focused, |d| d.hover(|s| s.bg(pal.surface_hover)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.focused_column.as_deref() == Some(col_name.as_str()) {
                            this.focused_column = None;
                        } else {
                            this.focused_column = Some(col_name.clone());
                        }
                        cx.notify();
                    }))
                    .context_menu(move |menu, _win, _cx| {
                        let v1 = vh.clone();
                        let c1 = col_ctx.clone();
                        let v2 = vh.clone();
                        let c2 = col_ctx.clone();
                        let v3 = vh.clone();
                        let c3 = col_ctx.clone();
                        let t3 = tbl_ctx.clone();
                        let v4 = vh.clone();
                        let c4 = col_ctx.clone();
                        let t4 = tbl_ctx.clone();
                        let v5 = vh.clone();
                        let c5 = col_ctx.clone();
                        let v6 = vh.clone();
                        let c6 = col_ctx.clone();

                        let mut m = menu
                            .item(
                                PopupMenuItem::new("升序 / 汉语拼音正序排列")
                                    .icon(IconName::ArrowUp)
                                    .on_click(move |_, win, cx| {
                                        let col = c1.clone();
                                        v1.update(cx, |this, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SortByColumn {
                                                    column: col,
                                                    descending: false,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("从高到低降序排列")
                                    .icon(IconName::ArrowDown)
                                    .on_click(move |_, win, cx| {
                                        let col = c2.clone();
                                        v2.update(cx, |this, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SortByColumn {
                                                    column: col,
                                                    descending: true,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        });
                                    }),
                            );

                        if let Some(tbl) = t3 {
                            let tbl_dedup = t4.unwrap();
                            m = m
                                .item(
                                    PopupMenuItem::new("统计各值频次分布 (GROUP BY)")
                                        .icon(IconName::Activity)
                                        .on_click(move |_, win, cx| {
                                            let qc = quote_ident(&c3);
                                            let sql = format!(
                                                "SELECT {}, COUNT(*) AS 笔数 FROM {} GROUP BY {} ORDER BY 笔数 DESC",
                                                qc,
                                                tbl.qualified_sql(),
                                                qc
                                            );
                                            let tag = format!("「{}」频次统计", c3);
                                            v3.update(cx, |this, cx| {
                                                this.apply_action(
                                                    WorkbenchAction::ExecuteSheetSql {
                                                        sql,
                                                        summary_tag: Some(tag),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("查看去重唯一值 (DISTINCT)")
                                        .icon(IconName::Layers)
                                        .on_click(move |_, win, cx| {
                                            let qc = quote_ident(&c4);
                                            let sql = format!(
                                                "SELECT DISTINCT {} FROM {}",
                                                qc,
                                                tbl_dedup.qualified_sql()
                                            );
                                            let tag = format!("「{}」唯一值", c4);
                                            v4.update(cx, |this, cx| {
                                                this.apply_action(
                                                    WorkbenchAction::ExecuteSheetSql {
                                                        sql,
                                                        summary_tag: Some(tag),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            });
                                        }),
                                );
                        }

                        m.separator()
                            .item(
                                PopupMenuItem::new("恢复默认自适应列宽")
                                    .icon(IconName::RotateCcw)
                                    .on_click(move |_, _, cx| {
                                        let col = c5.clone();
                                        v5.update(cx, |this, cx| {
                                            this.col_widths.remove(&col);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("复制字段名")
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _, cx| {
                                        let col = c6.clone();
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            col.clone(),
                                        ));
                                        v6.update(cx, |this, cx| {
                                            this.partner_whisper =
                                                Some(format!("已复制字段名「{}」。", col));
                                            cx.notify();
                                        });
                                    }),
                            )
                    })
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(ts.caption)
                                    .text_color(if focused {
                                        pal.accent
                                    } else {
                                        pal.ink_primary
                                    })
                                    .child(col.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child(col.short_type_badge()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when_some(tbl_for_sens, |d, tbl| {
                                let (s_icon, s_col) = match col.sensitivity {
                                    SensitivityLevel::Secret => {
                                        (IconName::LockKeyhole, pal.amber_warn)
                                    }
                                    SensitivityLevel::Sensitive => (IconName::Shield, pal.accent),
                                    SensitivityLevel::Public => (IconName::LockOpen, pal.ink_faint),
                                };
                                d.child(
                                    div()
                                        .id(("col-sens-btn", c_idx))
                                        .cursor_pointer()
                                        .p(px(3.0))
                                        .rounded(px(4.5))
                                        .hover(|s| s.bg(pal.surface))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            cx.stop_propagation();
                                            this.apply_action(
                                                WorkbenchAction::SetColumnSensitivity {
                                                    table: tbl.clone(),
                                                    column: col_for_sens.clone(),
                                                    level: next_sens,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.partner_whisper = Some(format!(
                                                "已将字段「{}」标记为「{}」。",
                                                col_for_sens,
                                                next_sens.label_cn()
                                            ));
                                        }))
                                        .child(vec_icon(s_icon, 11.5, s_col)),
                                )
                            })
                            .child(
                                div()
                                    .id(("col-sort-btn", c_idx))
                                    .cursor_pointer()
                                    .p(px(3.0))
                                    .rounded(px(4.5))
                                    .when(cur_sort_desc.is_some(), |d| d.bg(pal.accent_soft))
                                    .hover(|s| s.bg(pal.surface))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        cx.stop_propagation();
                                        this.apply_action(
                                            WorkbenchAction::SortByColumn {
                                                column: col_for_sort.clone(),
                                                descending: next_desc,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(
                                        match cur_sort_desc {
                                            Some(false) => IconName::ArrowUp,
                                            Some(true) => IconName::ArrowDown,
                                            None => IconName::ArrowUpDown,
                                        },
                                        11.5,
                                        if cur_sort_desc.is_some() {
                                            pal.accent
                                        } else {
                                            pal.ink_faint
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id(("col-resize-grip", c_idx))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(7.0))
                            .cursor_col_resize()
                            .hover(|s| s.bg(pal.accent_border))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.col_widths.remove(&col_for_resize);
                                    } else {
                                        this.resizing_col = Some((
                                            col_for_resize.clone(),
                                            f32::from(ev.position.x),
                                            col_w,
                                        ));
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        let widths_for_list = col_px_widths.clone();

        div()
            .id("sheet-viewport-root")
            .size_full()
            .relative()
            .bg(pal.surface)
            .flex()
            .flex_col()
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let delta = ev.delta.pixel_delta(ts.row_height);
                if delta.x.abs() > px(0.5) {
                    let cur = this.sheet_h_scroll_handle.offset();
                    let max_x = this.sheet_h_scroll_handle.max_offset().x;
                    let next_x = (cur.x + delta.x).clamp(-max_x, px(0.0));
                    if (next_x - cur.x).abs() > px(0.1) {
                        this.sheet_h_scroll_handle.set_offset(point(next_x, px(0.0)));
                        cx.notify();
                    }
                }
            }))
            // 1. 置顶不动列头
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
                            .id("sheet-head-hscroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.sheet_h_scroll_handle)
                            .child(
                                div()
                                    .w(px(cols_total_w))
                                    .h_full()
                                    .flex()
                                    .children(header_cells),
                            ),
                    ),
            )
            // 2. 虚拟滚动数据行主体
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pr(sb_size)
                    .pb(sb_size)
                    .child(
                        uniform_list(
                            "sheet-virtual-rows",
                            total_rows,
                            cx.processor(move |this, range: Range<usize>, _window, cx| {
                                let clamped_end = range.end.min(total_rows);
                                if range.start < clamped_end {
                                    this.schedule_missing_blocks(
                                        range.start,
                                        clamped_end,
                                        total_rows,
                                        cx,
                                    );
                                }

                                let sel_rect = this.normalized_selection_rect();
                                let scroll_x = this.sheet_h_scroll_handle.offset().x;
                                let view_for_cells = cx.entity();
                                let cur_sql_base = this
                                    .snapshot
                                    .focused_table
                                    .as_ref()
                                    .map(|t| format!("SELECT * FROM {}", t.qualified_sql()))
                                    .or_else(|| {
                                        this.snapshot.sheet_page.as_ref().map(|p| p.sql.clone())
                                    })
                                    .unwrap_or_default();

                                range
                                    .map(|global_r| {
                                        let row_opt = this.get_cached_row(global_r).cloned();
                                        let zebra_bg = if global_r % 2 == 1 {
                                            if pal.is_dark {
                                                rgba(0xFFFFFF04).into()
                                            } else {
                                                rgba(0x17161405).into()
                                            }
                                        } else {
                                            pal.surface
                                        };

                                        div()
                                            .h(ts.row_height)
                                            .w_full()
                                            .bg(zebra_bg)
                                            .border_b_1()
                                            .border_color(pal.hairline)
                                            .hover(|s| s.bg(pal.surface_subtle))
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
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child((global_r + 1).to_string()),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .ml(scroll_x)
                                                            .w(px(cols_total_w))
                                                            .h_full()
                                                            .flex()
                                                            .children(cols.iter().enumerate().map(
                                                                |(c_idx, col)| {
                                                                    let w = widths_for_list[c_idx];
                                                                    let is_loading_row =
                                                                        row_opt.is_none();
                                                                    let val_opt = row_opt
                                                                        .as_ref()
                                                                        .and_then(|r| r.get(c_idx))
                                                                        .cloned()
                                                                        .flatten();
                                                                    let row_tsv = row_opt
                                                                        .as_ref()
                                                                        .map(|r| {
                                                                            r.iter()
                                                                                .map(|v| {
                                                                                    v.as_deref()
                                                                                        .unwrap_or("")
                                                                                        .replace(
                                                                                            ['\t', '\n'],
                                                                                            " ",
                                                                                        )
                                                                                })
                                                                                .collect::<Vec<_>>()
                                                                                .join("\t")
                                                                        })
                                                                        .unwrap_or_default();
                                                                    let col_focused = this
                                                                        .focused_column
                                                                        .as_deref()
                                                                        == Some(col.name.as_str());
                                                                    let in_sel = sel_rect
                                                                        .is_some_and(
                                                                            |(r1, r2, c1, c2)| {
                                                                                global_r >= r1
                                                                                    && global_r
                                                                                        <= r2
                                                                                    && c_idx >= c1
                                                                                    && c_idx <= c2
                                                                            },
                                                                        );
                                                                    let col_title =
                                                                        col.name.clone();
                                                                    let col_ctx_name =
                                                                        col.name.clone();
                                                                    let col_is_num = col.is_numeric;
                                                                    let full_text = val_opt
                                                                        .clone()
                                                                        .unwrap_or_else(|| {
                                                                            "NULL".into()
                                                                        });
                                                                    let ctx_val = val_opt.clone();
                                                                    let vc = view_for_cells.clone();
                                                                    let sql_base_for_cell =
                                                                        cur_sql_base.clone();

                                                                    div()
                                                                        .id((
                                                                            "vcell",
                                                                            global_r * 128 + c_idx,
                                                                        ))
                                                                        .w(px(w))
                                                                        .h_full()
                                                                        .flex_shrink_0()
                                                                        .px(px(11.0))
                                                                        .border_r_1()
                                                                        .border_color(pal.hairline)
                                                                        .when(in_sel, |d| {
                                                                            d.bg(pal.accent_soft)
                                                                        })
                                                                        .when(
                                                                            !in_sel && col_focused,
                                                                            |d| {
                                                                                d.bg(rgba(
                                                                                    if pal.is_dark {
                                                                                        0x6CA6DC0F
                                                                                    } else {
                                                                                        0x1F4E7809
                                                                                    },
                                                                                ))
                                                                            },
                                                                        )
                                                                        .flex()
                                                                        .items_center()
                                                                        .when(col.is_numeric, |d| {
                                                                            d.justify_end()
                                                                                .font_features(
                                                                                    tabular_nums(),
                                                                                )
                                                                        })
                                                                        .overflow_hidden()
                                                                        .on_mouse_down(
                                                                            MouseButton::Left,
                                                                            cx.listener(
                                                                                move |this,
                                                                                      ev: &MouseDownEvent,
                                                                                      _,
                                                                                      cx| {
                                                                                    if ev
                                                                                        .click_count
                                                                                        >= 2
                                                                                    {
                                                                                        this.inspected_cell = Some((
                                                                                            col_title
                                                                                                .clone(),
                                                                                            full_text
                                                                                                .clone(),
                                                                                        ));
                                                                                    } else if ev
                                                                                        .modifiers
                                                                                        .shift
                                                                                        && this
                                                                                            .selection_anchor
                                                                                            .is_some()
                                                                                    {
                                                                                        this.selection_focus = Some((
                                                                                            global_r,
                                                                                            c_idx,
                                                                                        ));
                                                                                    } else {
                                                                                        this.selection_anchor = Some((
                                                                                            global_r,
                                                                                            c_idx,
                                                                                        ));
                                                                                        this.selection_focus = Some((
                                                                                            global_r,
                                                                                            c_idx,
                                                                                        ));
                                                                                    }
                                                                                    cx.notify();
                                                                                },
                                                                            ),
                                                                        )
                                                                        .context_menu(move |menu, _win, _cx| {
                                                                            let v_copy = vc.clone();
                                                                            let txt_copy = ctx_val
                                                                                .clone()
                                                                                .unwrap_or_default();
                                                                            let v_ins = vc.clone();
                                                                            let c_ins =
                                                                                col_ctx_name.clone();
                                                                            let txt_ins = ctx_val
                                                                                .clone()
                                                                                .unwrap_or_else(|| {
                                                                                    "NULL".into()
                                                                                });
                                                                            let v_eq = vc.clone();
                                                                            let c_eq =
                                                                                col_ctx_name.clone();
                                                                            let val_eq =
                                                                                ctx_val.clone();
                                                                            let base_eq =
                                                                                sql_base_for_cell
                                                                                    .clone();
                                                                            let v_ne = vc.clone();
                                                                            let c_ne =
                                                                                col_ctx_name.clone();
                                                                            let val_ne =
                                                                                ctx_val.clone();
                                                                            let base_ne =
                                                                                sql_base_for_cell
                                                                                    .clone();
                                                                            let v_row = vc.clone();
                                                                            let r_tsv =
                                                                                row_tsv.clone();

                                                                            menu.item(
                                                                                PopupMenuItem::new(
                                                                                    "复制此格内容",
                                                                                )
                                                                                .icon(IconName::Copy)
                                                                                .on_click(move |_, _, cx| {
                                                                                    cx.write_to_clipboard(
                                                                                        ClipboardItem::new_string(
                                                                                            txt_copy.clone(),
                                                                                        ),
                                                                                    );
                                                                                    v_copy.update(cx, |this, cx| {
                                                                                        this.partner_whisper = Some("已复制单元格内容。".into());
                                                                                        cx.notify();
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "右侧展开详阅完整文本",
                                                                                )
                                                                                .icon(IconName::BookOpen)
                                                                                .on_click(move |_, _, cx| {
                                                                                    let c_n = c_ins.clone();
                                                                                    let t_v = txt_ins.clone();
                                                                                    v_ins.update(cx, |this, cx| {
                                                                                        this.inspected_cell = Some((c_n, t_v));
                                                                                        cx.notify();
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .separator()
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "仅看等于此值的记录 (=)",
                                                                                )
                                                                                .icon(IconName::Search)
                                                                                .on_click(move |_, win, cx| {
                                                                                    if base_eq.is_empty() {
                                                                                        return;
                                                                                    }
                                                                                    let qc = quote_ident(&c_eq);
                                                                                    let (pred, tag) = match &val_eq {
                                                                                        None => (
                                                                                            format!("{} IS NULL", qc),
                                                                                            format!("{} 为空", c_eq),
                                                                                        ),
                                                                                        Some(s) if col_is_num => (
                                                                                            format!("{} = {}", qc, s),
                                                                                            format!("{} = {}", c_eq, s),
                                                                                        ),
                                                                                        Some(s) => (
                                                                                            format!("{} = '{}'", qc, s.replace('\'', "''")),
                                                                                            format!("{} = {}", c_eq, s),
                                                                                        ),
                                                                                    };
                                                                                    let sql = format!(
                                                                                        "SELECT * FROM ({}) AS __f WHERE {}",
                                                                                        base_eq.trim_end_matches(';'),
                                                                                        pred
                                                                                    );
                                                                                    v_eq.update(cx, |this, cx| {
                                                                                        this.apply_action(
                                                                                            WorkbenchAction::ExecuteSheetSql {
                                                                                                sql,
                                                                                                summary_tag: Some(tag),
                                                                                            },
                                                                                            "用户",
                                                                                            win,
                                                                                            cx,
                                                                                        );
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "排除此值的记录 (!=)",
                                                                                )
                                                                                .icon(IconName::X)
                                                                                .on_click(move |_, win, cx| {
                                                                                    if base_ne.is_empty() {
                                                                                        return;
                                                                                    }
                                                                                    let qc = quote_ident(&c_ne);
                                                                                    let (pred, tag) = match &val_ne {
                                                                                        None => (
                                                                                            format!("{} IS NOT NULL", qc),
                                                                                            format!("排除 {} 为空", c_ne),
                                                                                        ),
                                                                                        Some(s) if col_is_num => (
                                                                                            format!("{} IS DISTINCT FROM {}", qc, s),
                                                                                            format!("{} != {}", c_ne, s),
                                                                                        ),
                                                                                        Some(s) => (
                                                                                            format!("{} IS DISTINCT FROM '{}'", qc, s.replace('\'', "''")),
                                                                                            format!("{} != {}", c_ne, s),
                                                                                        ),
                                                                                    };
                                                                                    let sql = format!(
                                                                                        "SELECT * FROM ({}) AS __f WHERE {}",
                                                                                        base_ne.trim_end_matches(';'),
                                                                                        pred
                                                                                    );
                                                                                    v_ne.update(cx, |this, cx| {
                                                                                        this.apply_action(
                                                                                            WorkbenchAction::ExecuteSheetSql {
                                                                                                sql,
                                                                                                summary_tag: Some(tag),
                                                                                            },
                                                                                            "用户",
                                                                                            win,
                                                                                            cx,
                                                                                        );
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .separator()
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "复制当前整行 (TSV)",
                                                                                )
                                                                                .icon(IconName::Table2)
                                                                                .on_click(move |_, _, cx| {
                                                                                    cx.write_to_clipboard(
                                                                                        ClipboardItem::new_string(
                                                                                            r_tsv.clone(),
                                                                                        ),
                                                                                    );
                                                                                    v_row.update(cx, |this, cx| {
                                                                                        this.partner_whisper = Some("已复制当前整行数据（TSV）。".into());
                                                                                        cx.notify();
                                                                                    });
                                                                                }),
                                                                            )
                                                                        })
                                                                        .child(if is_loading_row {
                                                                            div()
                                                                                .w(px(56.0))
                                                                                .h(px(10.0))
                                                                                .rounded(px(4.0))
                                                                                .bg(pal
                                                                                    .surface_subtle)
                                                                                .into_any_element()
                                                                        } else {
                                                                            match val_opt {
                                                                                None => div()
                                                                                    .text_size(
                                                                                        ts.cell,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.ink_faint,
                                                                                    )
                                                                                    .child("—")
                                                                                    .into_any_element(),
                                                                                Some(v) => div()
                                                                                    .overflow_hidden()
                                                                                    .text_size(
                                                                                        ts.cell,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.ink_primary,
                                                                                    )
                                                                                    .child(v)
                                                                                    .into_any_element(),
                                                                            }
                                                                        })
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .into_any_element()
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.sheet_scroll_handle)
                        .size_full(),
                    ),
            )
            // 3. 右侧常驻纵向可拖拽滚动条
            .child(
                div()
                    .absolute()
                    .top(ts.header_height)
                    .right_0()
                    .bottom(sb_size)
                    .w(sb_size)
                    .bg(pal.surface_subtle)
                    .border_l_1()
                    .border_color(pal.border)
                    .child(
                        Scrollbar::vertical(&self.sheet_scroll_handle)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always)
                            .max_fps(120),
                    ),
            )
            // 4. 底部常驻横向可拖拽滚动条
            .child(
                div()
                    .absolute()
                    .left(px(ROW_NUM_GUTTER_WIDTH))
                    .right(sb_size)
                    .bottom_0()
                    .h(sb_size)
                    .bg(pal.surface_subtle)
                    .border_t_1()
                    .border_color(pal.border)
                    .child(
                        Scrollbar::horizontal(&self.sheet_h_scroll_handle)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always)
                            .max_fps(120),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right_0()
                    .bottom_0()
                    .size(sb_size)
                    .bg(pal.surface_subtle)
                    .border_l_1()
                    .border_t_1()
                    .border_color(pal.border),
            )
    }

    /// 零遮挡右侧可无级伸缩单元格详阅面板
    fn render_docked_cell_inspector(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        col_name: String,
        full_val: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let copy_val = full_val.clone();
        let char_count = full_val.chars().count();

        div()
            .size_full()
            .bg(pal.surface_elevated)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(ts.header_height)
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .overflow_hidden()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(format!("详阅 · {}", col_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("copy-cell-drawer")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(ts.micro)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_val.clone(),
                                        ));
                                        this.partner_whisper =
                                            Some("已复制该单元格完整内容。".into());
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::Copy, 11.5, pal.accent))
                                    .child("复制"),
                            )
                            .child(
                                div()
                                    .id("close-cell-drawer")
                                    .cursor_pointer()
                                    .p(px(3.0))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspected_cell = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(14.0))
                    .overflow_y_scrollbar()
                    .text_size(ts.body)
                    .text_color(pal.ink_primary)
                    .child(full_val),
            )
            .child(
                div()
                    .h(px(30.0))
                    .px(px(14.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .font_features(tabular_nums())
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(format!("共 {} 个字符", char_count)),
            )
    }

    /// 数据表底部 28px 精密状态与快捷跳转/导出栏（TablePlus / Linear 级商业完成度）
    fn render_sheet_status_footer(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_rows = page.total_rows as usize;
        let sort_desc = match &page.sort_state {
            Some(s) if s.pinyin_collation => format!(
                "排序：{}（ICU4X 拼音 {}）",
                s.column,
                if s.descending { "Z→A" } else { "A→Z" }
            ),
            Some(s) => format!(
                "排序：{}（{}）",
                s.column,
                if s.descending { "降序" } else { "升序" }
            ),
            None => "原始表序 · 右键任意单元格可快速筛选".to_string(),
        };

        let active_cell_info = self.normalized_selection_rect().and_then(|(r1, r2, c1, c2)| {
            if r1 == r2 && c1 == c2 {
                let col_name = page.columns.get(c1)?.name.as_str();
                let val = self
                    .get_cached_row(r1)
                    .and_then(|r| r.get(c1))
                    .and_then(|v| v.as_deref())
                    .unwrap_or("NULL");
                let preview: String = val.chars().take(36).collect();
                Some(format!("第 {} 行 · 「{}」= {}", r1 + 1, col_name, preview))
            } else {
                None
            }
        });

        div()
            .h(px(28.0))
            .w_full()
            .px(px(16.0))
            .bg(pal.surface_subtle)
            .border_t_1()
            .border_color(pal.border)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .text_size(ts.micro)
            .text_color(pal.ink_muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .font_features(tabular_nums())
                    .child(format!(
                        "共 {}（{} 列）",
                        format_cn_rows(page.total_rows),
                        page.columns.len()
                    ))
                    .child(div().h(px(10.0)).w(px(1.0)).bg(pal.border))
                    .child(sort_desc),
            )
            .child(if let Some(cell_str) = active_cell_info {
                div()
                    .overflow_hidden()
                    .font_features(tabular_nums())
                    .text_color(pal.ink_secondary)
                    .child(cell_str)
                    .into_any_element()
            } else {
                div().into_any_element()
            })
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
                                .py(px(2.0))
                                .rounded(px(4.5))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.5))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sheet_scroll_handle
                                        .scroll_to_item(0, ScrollStrategy::Top);
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::ArrowUpToLine, 11.0, pal.ink_muted))
                                .child("首行"),
                        )
                        .child(
                            div()
                                .id("jump-last-row")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.5))
                                .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                .flex()
                                .items_center()
                                .gap(px(3.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sheet_scroll_handle
                                        .scroll_to_item(last_ix, ScrollStrategy::Bottom);
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::ArrowDownToLine, 11.0, pal.ink_muted))
                                .child("末行"),
                        )
                    })
                    .child(div().h(px(10.0)).w(px(1.0)).bg(pal.border))
                    .child(
                        div()
                            .id("sheet-export-btn")
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| s.border_color(pal.accent).text_color(pal.accent))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_export_current_sheet(win, cx);
                            }))
                            .child(vec_icon(IconName::Download, 11.0, pal.accent))
                            .child("导出结果…"),
                    ),
            )
    }
}
