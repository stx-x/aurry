use std::ops::Range;
use std::sync::Arc;

use aurry_core::DEFAULT_SHEET_WINDOW;
use aurry_proto::{
    ColumnProfile, ColumnProfileKind, ExportFormat, MutationKind, MutationPreview,
    SensitivityLevel, SheetColumn, SheetPage, SpatialStage, TemporalGranularity, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::input::{Editor, Input};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sql_lsp::format_sql_standard;
use crate::ui_kit::{mono_font_family, resolve_editor_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

pub(crate) const ROW_NUM_GUTTER_WIDTH: f32 = 62.0;
pub(crate) const BLOCK_ROWS: usize = DEFAULT_SHEET_WINDOW as usize;
const BOTTOM_OVERSCROLL_ROWS: usize = 4;

#[derive(Clone)]
struct CategoryPieSlice {
    label: String,
    count: u64,
    share: f64,
    color: Hsla,
}

impl AurryWorkspace {
    pub(crate) fn effective_col_width(
        &self,
        col: &SheetColumn,
        sample_rows: &[Vec<Option<String>>],
        col_idx: usize,
    ) -> f32 {
        if let Some(&custom) = self.col_widths.get(&col.name) {
            return custom.clamp(92.0, 580.0);
        }
        let mut max_w = visual_char_width(&col.name) + 8;
        for row in sample_rows.iter().take(32) {
            if let Some(Some(val)) = row.get(col_idx) {
                max_w = max_w.max(visual_char_width(val));
            }
        }
        ((max_w as f32) * 7.6 + 64.0).clamp(142.0, 328.0)
    }

    pub(crate) fn normalized_selection_rect(&self) -> Option<(usize, usize, usize, usize)> {
        let (r1, c1) = self.selection_anchor?;
        let (r2, c2) = self.selection_focus.unwrap_or((r1, c1));
        Some((r1.min(r2), r1.max(r2), c1.min(c2), c1.max(c2)))
    }

    pub(crate) fn get_cached_row(&self, global_row: usize) -> Option<&Vec<Option<String>>> {
        let block_idx = (global_row / BLOCK_ROWS) as u64;
        let in_block = global_row % BLOCK_ROWS;
        self.sheet_block_cache
            .get(&block_idx)
            .and_then(|rows| rows.get(in_block))
    }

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
        self.show_ephemeral_toast(format!("已复制 {} 个单元格", cell_count), cx);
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

    /// 单表态硬朗精密顶栏：左端全中文库表路径 + 右端纯图标着色 SQL 动作组（运行/格式化/注释）与 SQL/偏好图标键
    pub(crate) fn render_sheet_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db_title = self.snapshot.workspace_kind.display_title();
        let (schema_prefix, table_title) = match &self.snapshot.focused_table {
            Some(t) if t.schema != "main" => (Some(t.schema.clone()), t.name.clone()),
            Some(t) => (None, t.name.clone()),
            None => (None, "查询结果".to_string()),
        };

        let page_opt = self.snapshot.sheet_page.as_ref();
        let has_pending_mut = self.snapshot.pending_mutation.is_some();

        let stats_badge = page_opt
            .map(|p| {
                format!(
                    "{} · {} 列 · {} 毫秒",
                    format_cn_rows(p.total_rows),
                    p.columns.len(),
                    p.elapsed_ms
                )
            })
            .unwrap_or_default();

        let selection_summary = page_opt.and_then(|p| self.compute_selection_summary(p));
        let has_sql_selection = !self
            .sql_editor
            .read(cx)
            .selected_text()
            .to_string()
            .trim()
            .is_empty();
        let sql_open = self.sql_pane_open;

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            // 左段：库名 / 分区 / 表名 + 中文体量指标（超长表名自动安全省略，绝不挤出右侧控件）
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .id("sheet-crumb-home")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(3.5))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .tooltip(|window, cx| Tooltip::new("返回全部数据表").build(window, cx))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_filter_column = None;
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::Orbit, 13.5, pal.accent))
                            .child(
                                div()
                                    .max_w(px(160.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child(db_title),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(pal.ink_faint)
                            .text_size(ts.caption)
                            .child("/"),
                    )
                    .when_some(schema_prefix, |el, sc| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(120.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(ts.caption)
                                .text_color(pal.ink_muted)
                                .child(sc),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(pal.ink_faint)
                                .text_size(ts.caption)
                                .child("/"),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(340.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(table_title),
                    )
                    .when(!stats_badge.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .pl(px(4.0))
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child(stats_badge),
                        )
                    }),
            )
            // 中段：选区聚合微标 / 撤回变更按钮
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .when_some(selection_summary, |el, sel_txt| {
                        el.child(
                            div()
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded(px(6.5))
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.accent)
                                .child(sel_txt)
                                .child(
                                    div()
                                        .id("copy-sel-btn")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_selection_to_clipboard(cx);
                                        }))
                                        .child(vec_icon(IconName::Copy, 10.5, pal.accent))
                                        .child("复制"),
                                ),
                        )
                    })
                    .when(self.snapshot.can_undo_mutation && !has_pending_mut, |el| {
                        el.child(
                            div()
                                .id("sheet-undo-mutation-btn")
                                .cursor_pointer()
                                .px(px(8.5))
                                .py(px(3.0))
                                .rounded(px(6.5))
                                .bg(pal.amber_soft)
                                .border_1()
                                .border_color(pal.amber_warn)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.amber_warn)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::UndoLastMutation,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("已撤回最近一次修改", cx);
                                }))
                                .child(vec_icon(IconName::Undo2, 11.0, pal.amber_warn))
                                .child("撤回修改"),
                        )
                    }),
            )
            // 右段：SQL 精工药丸（展开时自然延展容纳 3 枚无底色彩色分离图标：运行/格式化/注释） + 明确分隔 + 偏好药丸
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    // 一体化 SQL 药丸组（SQL 图标与三枚彩色无背景动作图标归为同一组，内部宽敞隔开）
                    .child(if sql_open {
                        let run_tip = if has_sql_selection {
                            "运行选中 SQL 片段 (⌘↵)"
                        } else {
                            "运行 SQL (⌘↵)"
                        };
                        div()
                            .h(px(26.0))
                            .pl(px(3.0))
                            .pr(px(14.0))
                            .rounded_full()
                            .bg(if pal.is_dark {
                                rgba(0x131D2EFF)
                            } else {
                                rgba(0xEFF6FFFF)
                            })
                            .border_1()
                            .border_color(pal.accent_border)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            // SQL 内嵌激活药丸（轻点收起）
                            .child(
                                div()
                                    .id("toggle-sql-pane")
                                    .cursor_pointer()
                                    .h(px(20.0))
                                    .px(px(10.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("收起 SQL 编辑器 (⌘E)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sql_pane_open = false;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::CodeXml, 12.5, pal.accent_fg)),
                            )
                            // 组内清晰细隔线
                            .child(
                                div()
                                    .mx(px(10.0))
                                    .w(px(1.0))
                                    .h(px(12.0))
                                    .bg(pal.border_strong),
                            )
                            // 三枚纯彩色无底色图标（宽敞分离，不堆挤）
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(15.0))
                                    // 1. 运行（翡翠绿纯图标）
                                    .child(
                                        div()
                                            .id("top-run-sql-icon")
                                            .cursor_pointer()
                                            .px(px(2.0))
                                            .py(px(2.0))
                                            .hover(|s| s.opacity(0.72))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(run_tip).build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_sql_editor_contents(window, cx);
                                            }))
                                            .child(vec_icon(IconName::Play, 13.5, pal.jade_ok)),
                                    )
                                    // 2. 格式化（靛蓝紫纯图标）
                                    .child(
                                        div()
                                            .id("top-fmt-sql-icon")
                                            .cursor_pointer()
                                            .px(px(2.0))
                                            .py(px(2.0))
                                            .hover(|s| s.opacity(0.72))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|window, cx| {
                                                Tooltip::new("格式化 SQL").build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.sql_editor.update(cx, |ed, cx| {
                                                    let formatted = format_sql_standard(
                                                        &ed.value().to_string(),
                                                    );
                                                    ed.set_value(formatted, win, cx);
                                                    ed.focus(win, cx);
                                                });
                                                cx.notify();
                                            }))
                                            .child(vec_icon(
                                                IconName::WandSparkles,
                                                13.5,
                                                pal.pulse,
                                            )),
                                    )
                                    // 3. 注释（暖琥珀金纯图标）
                                    .child(
                                        div()
                                            .id("top-comment-sql-icon")
                                            .cursor_pointer()
                                            .px(px(2.0))
                                            .py(px(2.0))
                                            .hover(|s| s.opacity(0.72))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|window, cx| {
                                                Tooltip::new("切换行注释 (⌘/)").build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.toggle_sql_line_comments(win, cx);
                                            }))
                                            .child(vec_icon(
                                                IconName::MessageSquareCode,
                                                13.5,
                                                pal.amber_warn,
                                            )),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        // 收起态：独立青蓝金属药丸
                        div()
                            .id("toggle-sql-pane")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(13.0))
                            .rounded_full()
                            .bg(if pal.is_dark {
                                rgba(0x13243BFF)
                            } else {
                                rgba(0xE0F2FEFF)
                            })
                            .border_1()
                            .border_color(pal.accent_border)
                            .hover(|s| {
                                s.bg(pal.accent_soft).border_color(pal.accent)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|window, cx| {
                                Tooltip::new("展开 SQL 编辑器 (⌘E)").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.sql_pane_open = true;
                                this.sql_editor.update(cx, |ed, cx| ed.focus(win, cx));
                                cx.notify();
                            }))
                            .child(vec_icon(IconName::CodeXml, 13.5, pal.accent))
                            .into_any_element()
                    })
                    // 与导出/偏好药丸之间的清晰空间隔离竖线
                    .child(div().w(px(1.0)).h(px(14.0)).bg(pal.border))
                    // 共轭纯箭头导出药丸（↑_ 与库表导入 ↓_ 严格对称，无多余文字）
                    .when(page_opt.is_some() && !has_pending_mut, |el| {
                        let exp_open = self.export_popover_open;
                        el.child(
                            div()
                                .id("sheet-export-pill-btn")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(12.0))
                                .rounded_full()
                                .border_1()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .when(exp_open, |d| {
                                    d.bg(pal.jade_ok).border_color(pal.jade_ok)
                                })
                                .when(!exp_open, |d| {
                                    d.bg(pal.jade_soft)
                                        .border_color(pal.jade_ok.opacity(0.55))
                                        .hover(|s| s.border_color(pal.jade_ok).opacity(0.92))
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|window, cx| Tooltip::new("导出数据").build(window, cx))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.export_popover_open = !this.export_popover_open;
                                    this.open_filter_column = None;
                                    this.db_menu_open = false;
                                    cx.notify();
                                }))
                                .child(vec_icon(
                                    IconName::ArrowUpFromLine,
                                    13.0,
                                    if exp_open { pal.jade_fg } else { pal.jade_ok },
                                )),
                        )
                    })
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    pub(crate) fn render_sheet_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let page_opt = self.snapshot.sheet_page.clone();
        let pending_mut = self.snapshot.pending_mutation.clone();

        let sql_panel = self.render_sql_chamber(pal, ts, cx).into_any_element();
        let grid_or_diff: AnyElement = if let Some(preview) = pending_mut.clone() {
            self.render_mutation_diff_stage(preview, pal, ts, cx)
                .into_any_element()
        } else if let Some(page) = page_opt.clone() {
            self.render_virtualized_sheet_grid(page, pal, ts, window, cx)
                .into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(ts.body)
                .text_color(pal.ink_muted)
                .child("当前未打开数据表")
                .into_any_element()
        };

        let profile_visible =
            self.column_profile.is_some() || self.profile_loading_col.is_some();
        let profile_panel: AnyElement = if profile_visible {
            self.render_column_profile_drawer(pal, ts, cx)
                .into_any_element()
        } else {
            div().size_full().into_any_element()
        };

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().w_full().child(
                    v_resizable("sheet-sql-split").children([
                        resizable_panel()
                            .size(px(196.0))
                            .size_range(px(108.0)..px(460.0))
                            .flex_none()
                            .visible(self.sql_pane_open)
                            .child(sql_panel),
                        resizable_panel().child(
                            h_resizable("sheet-profile-split").children([
                                resizable_panel().child(grid_or_diff),
                                resizable_panel()
                                    .size(px(368.0))
                                    .size_range(px(292.0)..px(540.0))
                                    .flex_none()
                                    .visible(profile_visible)
                                    .child(profile_panel),
                            ]),
                        ),
                    ]),
                ),
            )
            .when_some(page_opt.clone().filter(|_| pending_mut.is_none()), |el, page| {
                el.child(self.render_sheet_status_footer(page, pal, ts, cx))
            })
            .when_some(
                page_opt.filter(|_| pending_mut.is_none() && self.export_popover_open),
                |el, page| el.child(self.render_export_format_popover(page, pal, ts, cx)),
            )
    }

    /// 极简精工导出浮窗（零多余解释文案 · 筛选态提供「当前筛选 / 整张原表」二选一 + 纯净格式菜单 + 涉密脱敏开关）
    fn render_export_format_popover(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused_table = self.snapshot.focused_table.clone();
        let default_stem = focused_table
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "查询结果".to_string());
        let mask_on = self.export_mask_secret;
        let can_choose_scope = !page.active_filters.is_empty() && focused_table.is_some();
        let export_full = can_choose_scope && self.sheet_export_full_table;
        let effective_sql = if export_full {
            focused_table
                .as_ref()
                .map(|t| format!("SELECT * FROM {}", t.qualified_sql()))
                .unwrap_or_else(|| page.sql.clone())
        } else {
            page.sql.clone()
        };

        div()
            .id("export-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.export_popover_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("export-popover-card")
                    .occlude()
                    .absolute()
                    .top(px(6.0))
                    .right(px(58.0))
                    .w(px(220.0))
                    .p(px(6.0))
                    .rounded(px(12.0))
                    .bg(pal.glass_hud)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // 当表头存在活跃筛选时，允许自由选择导出「当前筛选」还是「整张原表」
                    .when(can_choose_scope, |el| {
                        el.child(
                            div()
                                .mb(px(4.0))
                                .p(px(2.5))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .gap(px(2.5))
                                .child(
                                    div()
                                        .id("exp-scope-filtered")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .when(!export_full, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(export_full, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sheet_export_full_table = false;
                                            cx.notify();
                                        }))
                                        .child("当前筛选"),
                                )
                                .child(
                                    div()
                                        .id("exp-scope-full")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .when(export_full, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(!export_full, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sheet_export_full_table = true;
                                            cx.notify();
                                        }))
                                        .child("整张原表"),
                                ),
                        )
                    })
                    .children(ExportFormat::ALL.into_iter().enumerate().map(|(i, fmt)| {
                        let (icon, tint) = match fmt {
                            ExportFormat::Xlsx => (IconName::FileSpreadsheet, pal.jade_ok),
                            ExportFormat::Csv => (IconName::FileText, pal.accent),
                            ExportFormat::Parquet => (IconName::Layers, pal.pulse),
                            ExportFormat::Json => (IconName::Braces, pal.amber_warn),
                        };
                        let sql = effective_sql.clone();
                        let stem = default_stem.clone();
                        div()
                            .id(("exp-fmt-opt", i))
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.pick_and_export_query(
                                    sql.clone(),
                                    stem.clone(),
                                    fmt,
                                    this.export_mask_secret,
                                    win,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(vec_icon(icon, 14.0, tint))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(fmt.short_name()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!(".{}", fmt.extension())),
                            )
                    }))
                    .child(div().my(px(4.0)).h(px(1.0)).w_full().bg(pal.hairline))
                    // 涉密列脱敏微型拨动开关
                    .child(
                        div()
                            .id("exp-toggle-mask-secret")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .tooltip(|window, cx| {
                                Tooltip::new("仅对涉密列柔化脱敏后写出，原表不受影响")
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.export_mask_secret = !this.export_mask_secret;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.micro)
                                    .text_color(if mask_on {
                                        pal.ink_primary
                                    } else {
                                        pal.ink_muted
                                    })
                                    .child(vec_icon(
                                        IconName::Shield,
                                        12.5,
                                        if mask_on {
                                            pal.amber_warn
                                        } else {
                                            pal.ink_faint
                                        },
                                    ))
                                    .child("涉密脱敏"),
                            )
                            .child(Self::render_micro_switch(mask_on, pal.amber_warn, pal)),
                    ),
            )
    }

    /// 零多余栏位的纯净 SQL 编辑器（运行/格式化/注释已上移至顶栏 · 内置 Cascadia Mono 或用户自选本机字体）
    fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor_font =
            resolve_editor_font_family(&self.snapshot.settings.editor_font_family);

        div()
            .size_full()
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .px(px(10.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .font_family(editor_font)
                    .text_size(ts.code)
                    .child(
                        Editor::new(&self.sql_editor)
                            .h(relative(1.0))
                            .bordered(false),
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
                        .font_family(mono_font_family())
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
                                    12.5,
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
                                .child(vec_icon(IconName::X, 12.0, pal.cinnabar_danger)),
                        ),
                )
            })
    }

    /// 原地修改预演审阅视图（全中文 + 双向常驻滚动条）
    fn render_mutation_diff_stage(
        &self,
        preview: MutationPreview,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kind_label = match preview.kind {
            MutationKind::Update => format!(
                "修改预演 · {}（共 {} 行受影响）",
                preview.target_table.name, preview.updated_rows
            ),
            MutationKind::Delete => format!(
                "删除预演 · {}（共 {} 行待移除）",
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
            .map(|(i, c)| (self.effective_col_width(c, &empty_sample, i) + 20.0).clamp(132.0, 360.0))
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
                    .px(px(18.0))
                    .py(px(9.0))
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
                                15.0,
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
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(format!("{} 毫秒", preview.elapsed_ms)),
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
                                    .px(px(11.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.border_color(pal.border_strong))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CancelPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_secondary))
                                    .child("放弃"),
                            )
                            .child(
                                div()
                                    .id("diff-save-as-new-btn")
                                    .cursor_pointer()
                                    .px(px(11.5))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.bg(pal.accent_soft))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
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
                                        this.show_ephemeral_toast(
                                            format!("已另存为新表 {}", tbl_name),
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::TableProperties, 12.5, pal.accent))
                                    .child("另存新表"),
                            )
                            .child(
                                div()
                                    .id("diff-commit-btn")
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.jade_ok)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.jade_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CommitPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.show_ephemeral_toast("变更已提交，随时可撤回", cx);
                                    }))
                                    .child(vec_icon(IconName::Check, 12.5, pal.jade_fg))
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
                    .child("本次操作未影响任何数据行")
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
                                    .child("#"),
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
                                                    .px(px(11.0))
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
                                    row_count + BOTTOM_OVERSCROLL_ROWS,
                                    move |range: Range<usize>, _win, _cx| {
                                        let sx = h_handle_for_rows.offset().x;
                                        range
                                            .map(|idx| {
                                                if idx >= row_count {
                                                    return div().h(ts.row_height).w_full();
                                                }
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
                    // 左下角与右下角精密收口，消除 # 列与双滚动条交汇处的露白断层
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
                    )
                    .into_any_element()
            })
    }

    /// 120 FPS 丝滑跟手虚拟数据表（行+当前格跟手 · 精准列锚定漏斗筛选 · 普通单排/Shift多重排序 · 无多余顶部/底部条）
    fn render_virtualized_sheet_grid(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cols = page.columns.clone();
        let total_rows = page.total_rows as usize;
        let sort_states = page.sort_states.clone();
        let active_filters = page.active_filters.clone();
        let focused_tbl = self.snapshot.focused_table.clone();

        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| self.effective_col_width(c, &page.rows, i))
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();
        let sb_size = Scrollbar::width();

        let profile_visible =
            self.column_profile.is_some() || self.profile_loading_col.is_some();
        let grid_avail_w = (f32::from(window.viewport_size().width)
            - if profile_visible { 368.0 } else { 0.0 })
        .max(340.0);

        let profiled_col_name = self
            .column_profile
            .as_ref()
            .map(|p| p.column_name.as_str())
            .or(self.profile_loading_col.as_deref());

        let row_hover_tint: Hsla = if pal.is_dark {
            rgba(0x38BDF814).into()
        } else {
            rgba(0x0284C70D).into()
        };
        let cell_hover_tint: Hsla = if pal.is_dark {
            rgba(0x38BDF826).into()
        } else {
            rgba(0x0284C71C).into()
        };

        let header_cells: Vec<AnyElement> = cols
            .iter()
            .enumerate()
            .map(|(c_idx, col)| {
                let col_w = col_px_widths[c_idx];
                let col_name_dbl = col.name.clone();
                let col_for_filter = col.name.clone();
                let col_for_sort = col.name.clone();
                let col_for_sens = col.name.clone();
                let col_for_resize = col.name.clone();
                let tbl_for_sens = focused_tbl.clone();

                let is_profiled = profiled_col_name == Some(col.name.as_str());
                let active_filter_expr = active_filters
                    .iter()
                    .find(|f| f.column == col.name)
                    .map(|f| f.raw_expr.clone());
                let is_filtered = active_filter_expr.is_some();
                let is_filter_open = self
                    .open_filter_column
                    .as_ref()
                    .is_some_and(|(n, _)| n == &col.name);

                let cur_sort_desc = sort_states
                    .iter()
                    .find(|s| s.column == col.name)
                    .map(|s| s.descending);
                let next_sens = col.sensitivity.cycle_next();

                let funnel_tip: SharedString = match &active_filter_expr {
                    Some(expr) => format!("当前筛选：{}（点击修改或取消）", expr).into(),
                    None => "筛选此列".into(),
                };
                let sort_tip: SharedString = match cur_sort_desc {
                    Some(false) => "已按升序排列（点击切换方向，按住 Shift 多重排序）".into(),
                    Some(true) => "已按降序排列（点击切换方向，按住 Shift 多重排序）".into(),
                    None => "按此列排序（按住 Shift 点击可多重排序）".into(),
                };

                div()
                    .id(("sheet-col-hdr", c_idx))
                    .relative()
                    .cursor_pointer()
                    .w(px(col_w))
                    .h_full()
                    .flex_shrink_0()
                    .pl(px(10.0))
                    .pr(px(11.0))
                    .border_r_1()
                    .border_color(pal.border)
                    .when(is_profiled, |d| d.bg(pal.accent_soft))
                    .when(!is_profiled, |d| d.hover(|s| s.bg(pal.surface_hover)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.0))
                    .when(is_profiled, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .bg(pal.accent),
                        )
                    })
                    // 单击聚焦该列（供隐式指代与灵光胶囊）；Alt/⌥+单击一键入词 @列名；双击展开右侧列分布透视舱
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            this.focused_sheet_column = Some(col_name_dbl.clone());
                            if ev.modifiers.alt {
                                let cur = this.omni_input.read(cx).value().to_string();
                                let sep = if cur.is_empty() || cur.ends_with(char::is_whitespace) {
                                    ""
                                } else {
                                    " "
                                };
                                let next = format!("{}{}@{} ", cur, sep, col_name_dbl);
                                this.omni_input.update(cx, |st, cx| {
                                    st.set_value(next, win, cx);
                                    st.focus(win, cx);
                                });
                                cx.notify();
                            } else if ev.click_count >= 2 {
                                this.request_column_profile(col_name_dbl.clone(), cx);
                            } else {
                                this.request_ai_suggestions(false, cx);
                                cx.notify();
                            }
                        }),
                    )
                    // 左侧：列名 + 中文类型微标
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(ts.caption)
                                    .text_color(if is_profiled || is_filtered {
                                        pal.accent
                                    } else {
                                        pal.ink_primary
                                    })
                                    .child(col.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child(col.short_type_badge()),
                            ),
                    )
                    // 右侧图标簇：[ 密级锁 | 漏斗筛选图标 | 排序图标 ]
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(2.5))
                            .when_some(tbl_for_sens, |d, tbl| {
                                let (s_icon, s_col, s_tip) = match col.sensitivity {
                                    SensitivityLevel::Secret => (
                                        IconName::LockKeyhole,
                                        pal.amber_warn,
                                        "当前密级：涉密（点击切换）",
                                    ),
                                    SensitivityLevel::Sensitive => (
                                        IconName::Shield,
                                        pal.accent,
                                        "当前密级：敏感（点击切换）",
                                    ),
                                    SensitivityLevel::Public => (
                                        IconName::LockOpen,
                                        pal.ink_faint,
                                        "当前密级：公开（点击切换）",
                                    ),
                                };
                                d.child(
                                    div()
                                        .id(("col-sens-btn", c_idx))
                                        .cursor_pointer()
                                        .p(px(2.5))
                                        .rounded(px(4.0))
                                        .hover(|s| s.bg(pal.surface))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(s_tip).build(window, cx)
                                        })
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
                                        }))
                                        .child(vec_icon(s_icon, 10.5, s_col)),
                                )
                            })
                            // 排序左侧的漏斗筛选图标（高亮表示已筛选，精准锚定当前点击列弹出，弹窗内直接取消筛选）
                            .child(
                                div()
                                    .id(("col-funnel-btn", c_idx))
                                    .cursor_pointer()
                                    .p(px(3.0))
                                    .rounded(px(4.5))
                                    .when(is_filtered || is_filter_open, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                    })
                                    .hover(|s| s.bg(pal.surface))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(funnel_tip.clone()).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, win, cx| {
                                        cx.stop_propagation();
                                        if this
                                            .open_filter_column
                                            .as_ref()
                                            .is_some_and(|(n, _)| n == &col_for_filter)
                                        {
                                            this.open_filter_column = None;
                                            this.filter_error_msg = None;
                                            cx.notify();
                                        } else {
                                            let click_x = f32::from(ev.position().x);
                                            this.open_column_filter_popover(
                                                col_for_filter.clone(),
                                                click_x,
                                                win,
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(vec_icon(
                                        IconName::Funnel,
                                        11.0,
                                        if is_filtered || is_filter_open {
                                            pal.accent
                                        } else {
                                            pal.ink_muted
                                        },
                                    )),
                            )
                            // 排序图标（单击单列排序 / 按住 Shift 点击多重排序，表头图标高亮即可，零冗余文字）
                            .child(
                                div()
                                    .id(("col-sort-btn", c_idx))
                                    .cursor_pointer()
                                    .p(px(3.0))
                                    .rounded(px(4.5))
                                    .when(cur_sort_desc.is_some(), |d| {
                                        d.bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                    })
                                    .hover(|s| s.bg(pal.surface))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(sort_tip.clone()).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, win, cx| {
                                        cx.stop_propagation();
                                        let is_multi = ev.modifiers().shift;
                                        this.apply_action(
                                            WorkbenchAction::ToggleColumnSort {
                                                column: col_for_sort.clone(),
                                                multi: is_multi,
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
                                        11.0,
                                        if cur_sort_desc.is_some() {
                                            pal.accent
                                        } else {
                                            pal.ink_muted
                                        },
                                    )),
                            ),
                    )
                    // 列宽拖拽把手
                    .child(
                        div()
                            .id(("col-resize-grip", c_idx))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(6.0))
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
        let active_filter_popover = self.open_filter_column.as_ref().and_then(|(cname, ax)| {
            let col_meta = cols.iter().find(|c| &c.name == cname)?.clone();
            Some((col_meta, *ax))
        });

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
            // 1. 置顶列头（无多余筛选芯片横条，筛选状态直接高亮漏斗图标，点击漏斗随时取消）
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
            // 2. 虚拟滚动数据行主体（鼠标滑到哪高亮到哪：行号列+整行柔光+当前列纵带+当前格精密框）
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
                            total_rows + BOTTOM_OVERSCROLL_ROWS,
                            cx.processor(move |this, range: Range<usize>, _window, cx| {
                                let data_end = range.end.min(total_rows);
                                if range.start < data_end {
                                    this.schedule_missing_blocks(
                                        range.start,
                                        data_end,
                                        total_rows,
                                        cx,
                                    );
                                }

                                let sel_rect = this.normalized_selection_rect();
                                let copied_flash = this.copied_flash_cell;
                                let scroll_x = this.sheet_h_scroll_handle.offset().x;
                                let view_for_cells = cx.entity();

                                range
                                    .map(|global_r| {
                                        if global_r >= total_rows {
                                            return div().h(ts.row_height).w_full();
                                        }
                                        let row_opt = this.get_cached_row(global_r).cloned();
                                        let zebra_bg = if global_r % 2 == 1 {
                                            if pal.is_dark {
                                                rgba(0xFFFFFF04).into()
                                            } else {
                                                rgba(0x0F172A04).into()
                                            }
                                        } else {
                                            pal.surface
                                        };

                                        div()
                                            .group("srow")
                                            .h(ts.row_height)
                                            .w_full()
                                            .bg(zebra_bg)
                                            .border_b_1()
                                            .border_color(pal.hairline)
                                            .hover(move |s| s.bg(row_hover_tint))
                                            .flex()
                                            // 行号槽：随整行悬停瞬间点亮青蓝标尺
                                            .child(
                                                div()
                                                    .w(px(ROW_NUM_GUTTER_WIDTH))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .px(px(10.0))
                                                    .bg(pal.surface_subtle)
                                                    .border_r_1()
                                                    .border_color(pal.border)
                                                    .group_hover("srow", move |s| {
                                                        s.bg(pal.accent_soft)
                                                            .text_color(pal.accent)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_faint)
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
                                                                    let just_copied = copied_flash
                                                                        == Some((global_r, c_idx));
                                                                    let copy_val = val_opt
                                                                        .clone()
                                                                        .unwrap_or_default();
                                                                    let ctx_val = val_opt.clone();
                                                                    let col_ctx_name =
                                                                        col.name.clone();
                                                                    let vc = view_for_cells.clone();

                                                                    div()
                                                                        .id((
                                                                            "vcell",
                                                                            global_r * 128 + c_idx,
                                                                        ))
                                                                        .w(px(w))
                                                                        .h_full()
                                                                        .flex_shrink_0()
                                                                        .px(px(10.0))
                                                                        .border_r_1()
                                                                        .border_color(pal.hairline)
                                                                        .when(just_copied, |d| {
                                                                            d.bg(pal.accent_soft)
                                                                                .border_1()
                                                                                .border_color(
                                                                                    pal.accent,
                                                                                )
                                                                        })
                                                                        .when(
                                                                            !just_copied && in_sel,
                                                                            |d| {
                                                                                d.bg(pal.accent_soft)
                                                                            },
                                                                        )
                                                                        // 行+当前格跟手高亮（纯 GPU 零重排）
                                                                        .hover(move |s| {
                                                                            s.bg(cell_hover_tint)
                                                                                .border_1()
                                                                                .border_color(
                                                                                    pal.accent_border,
                                                                                )
                                                                        })
                                                                        .flex()
                                                                        .items_center()
                                                                        .when(col.is_numeric, |d| {
                                                                            d.justify_end()
                                                                                .font_features(
                                                                                    tabular_nums(),
                                                                                )
                                                                        })
                                                                        .overflow_hidden()
                                                                        // 双击单元格：直接复制单元格完整内容 + 微光反馈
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
                                                                                        cx.write_to_clipboard(
                                                                                            ClipboardItem::new_string(
                                                                                                copy_val.clone(),
                                                                                            ),
                                                                                        );
                                                                                        let preview: String =
                                                                                            if copy_val.is_empty() {
                                                                                                "空值".into()
                                                                                            } else {
                                                                                                copy_val.chars().take(28).collect()
                                                                                            };
                                                                                        this.flash_copied_cell(
                                                                                            global_r,
                                                                                            c_idx,
                                                                                            cx,
                                                                                        );
                                                                                        this.show_ephemeral_toast(
                                                                                            format!("已复制：{}", preview),
                                                                                            cx,
                                                                                        );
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
                                                                            let v_eq = vc.clone();
                                                                            let c_eq =
                                                                                col_ctx_name.clone();
                                                                            let val_eq =
                                                                                ctx_val.clone();
                                                                            let v_ne = vc.clone();
                                                                            let c_ne =
                                                                                col_ctx_name.clone();
                                                                            let val_ne =
                                                                                ctx_val.clone();
                                                                            let v_row = vc.clone();
                                                                            let r_tsv =
                                                                                row_tsv.clone();

                                                                            menu.item(
                                                                                PopupMenuItem::new(
                                                                                    "复制单元格",
                                                                                )
                                                                                .icon(IconName::Copy)
                                                                                .on_click(move |_, _, cx| {
                                                                                    cx.write_to_clipboard(
                                                                                        ClipboardItem::new_string(
                                                                                            txt_copy.clone(),
                                                                                        ),
                                                                                    );
                                                                                    v_copy.update(cx, |this, cx| {
                                                                                        this.show_ephemeral_toast("已复制单元格", cx);
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "复制整行数据",
                                                                                )
                                                                                .icon(IconName::Table2)
                                                                                .on_click(move |_, _, cx| {
                                                                                    cx.write_to_clipboard(
                                                                                        ClipboardItem::new_string(
                                                                                            r_tsv.clone(),
                                                                                        ),
                                                                                    );
                                                                                    v_row.update(cx, |this, cx| {
                                                                                        this.show_ephemeral_toast("已复制整行", cx);
                                                                                    });
                                                                                }),
                                                                            )
                                                                            .separator()
                                                                            .item(
                                                                                PopupMenuItem::new(
                                                                                    "按此值筛选 (=)",
                                                                                )
                                                                                .icon(IconName::Funnel)
                                                                                .on_click(move |_, win, cx| {
                                                                                    let expr = match &val_eq {
                                                                                        None => "null".to_string(),
                                                                                        Some(s) => format!("={}", s),
                                                                                    };
                                                                                    v_eq.update(cx, |this, cx| {
                                                                                        this.apply_action(
                                                                                            WorkbenchAction::SetColumnFilter {
                                                                                                column: c_eq.clone(),
                                                                                                expression: Some(expr),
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
                                                                                    "排除此值 (!=)",
                                                                                )
                                                                                .icon(IconName::FunnelX)
                                                                                .on_click(move |_, win, cx| {
                                                                                    let expr = match &val_ne {
                                                                                        None => "!null".to_string(),
                                                                                        Some(s) => format!("!={}", s),
                                                                                    };
                                                                                    v_ne.update(cx, |this, cx| {
                                                                                        this.apply_action(
                                                                                            WorkbenchAction::SetColumnFilter {
                                                                                                column: c_ne.clone(),
                                                                                                expression: Some(expr),
                                                                                            },
                                                                                            "用户",
                                                                                            win,
                                                                                            cx,
                                                                                        );
                                                                                    });
                                                                                }),
                                                                            )
                                                                        })
                                                                        .child(if is_loading_row {
                                                                            div()
                                                                                .w(px((w * 0.45)
                                                                                    .clamp(36.0, 96.0)))
                                                                                .h(px(9.0))
                                                                                .rounded(px(4.0))
                                                                                .bg(pal.surface_subtle)
                                                                                .into_any_element()
                                                                        } else if let Some(v) =
                                                                            val_opt
                                                                        {
                                                                            div()
                                                                                .overflow_hidden()
                                                                                .text_size(ts.cell)
                                                                                .text_color(if just_copied {
                                                                                    pal.accent
                                                                                } else {
                                                                                    pal.ink_primary
                                                                                })
                                                                                .child(v)
                                                                                .into_any_element()
                                                                        } else {
                                                                            div()
                                                                                .text_size(ts.micro)
                                                                                .text_color(
                                                                                    pal.ink_faint,
                                                                                )
                                                                                .child("空")
                                                                                .into_any_element()
                                                                        })
                                                                },
                                                            )),
                                                    ),
                                            )
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.sheet_scroll_handle)
                        .size_full(),
                    ),
            )
            // 3. 右上角表头衔接块 + 常驻垂直滚动条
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
                        Scrollbar::vertical(&self.sheet_scroll_handle)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always)
                            .max_fps(120),
                    ),
            )
            // 4. 常驻水平滚动条（位于底部状态栏之上，悬浮舱已上移避让，全程无遮挡可拖曳）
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
                        Scrollbar::horizontal(&self.sheet_h_scroll_handle)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always)
                            .max_fps(120),
                    ),
            )
            // 4b. 左下角（# 行号列下端）与右下角（双滚动条交汇处）精密收口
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
            )
            // 5. 表头漏斗筛选悬浮浮窗（精准跟随对应列锚点，宽屏右侧列绝不飘回中间）
            .when_some(active_filter_popover, |el, (col_meta, click_x)| {
                let is_col_filtered = active_filters.iter().any(|f| f.column == col_meta.name);
                let total_active_filters = active_filters.len();
                el.child(self.render_column_filter_popover(
                    col_meta,
                    click_x,
                    grid_avail_w,
                    is_col_filtered,
                    total_active_filters,
                    pal,
                    ts,
                    cx,
                ))
            })
    }

    /// 精密表头漏斗筛选悬浮窗（按真实点击坐标与当前视口宽度精准锚定在对应列下方）
    #[allow(clippy::too_many_arguments)]
    fn render_column_filter_popover(
        &self,
        col: SheetColumn,
        funnel_click_x: f32,
        grid_avail_w: f32,
        is_col_filtered: bool,
        total_active_filters: usize,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let popover_w = 308.0f32;
        let top_px = f32::from(ts.header_height) + 4.0;
        let max_left = (grid_avail_w - popover_w - 14.0).max(14.0);
        // 让漏斗图标自然落在弹窗右上方区域，左列/中列/最右列均精准贴合对应列且绝不溢出窗口
        let left_px = (funnel_click_x - (popover_w - 42.0)).clamp(14.0, max_left);

        let syntax_hint = if col.is_numeric {
            ">33   >=1000   10..50   !=0   空值"
        } else if col.is_temporal() {
            ">2026-02   2026-01..2026-03   包含日期"
        } else {
            "直接输入即包含   =精确   !排除   ^前缀"
        };

        let quick_tokens: Vec<(&'static str, &'static str)> = if col.is_numeric {
            vec![(">0", ">0"), (">1万", ">10000"), ("!=0", "!=0"), ("非空", "!null")]
        } else if col.is_temporal() {
            vec![(">2026-02", ">2026-02-01"), ("非空", "!null"), ("为空", "null")]
        } else {
            vec![("非空", "!null"), ("为空", "null")]
        };

        div()
            .id("col-filter-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.open_filter_column = None;
                    this.filter_error_msg = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("col-filter-card")
                    .occlude()
                    .absolute()
                    .top(px(top_px))
                    .left(px(left_px))
                    .w(px(308.0))
                    .p(px(12.0))
                    .rounded(px(11.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.accent_border)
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
                                    .child(vec_icon(IconName::Funnel, 12.0, pal.accent))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(col.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(pal.surface_subtle)
                                            .text_size(px(9.5))
                                            .text_color(pal.accent)
                                            .child(col.short_type_badge()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("close-flt-pop")
                                    .cursor_pointer()
                                    .p(px(2.5))
                                    .rounded(px(4.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_filter_column = None;
                                        this.filter_error_msg = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                            ),
                    )
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(7.5))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .font_family(mono_font_family())
                            .text_color(pal.ink_primary)
                            .child(Input::new(&self.column_filter_input).appearance(false)),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(pal.ink_muted)
                            .child(syntax_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.0))
                            .children(quick_tokens.into_iter().enumerate().map(|(i, (lbl, expr))| {
                                div()
                                    .id(("flt-quick", i))
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border)
                                            .text_color(pal.accent)
                                    })
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_open_column_filter(expr, win, cx);
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .when_some(self.filter_error_msg.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.cinnabar_danger)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .pt(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id("flt-clear-btn")
                                            .cursor_pointer()
                                            .px(px(8.5))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .when(is_col_filtered, |d| {
                                                d.bg(pal.amber_soft)
                                                    .text_color(pal.amber_warn)
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(!is_col_filtered, |d| {
                                                d.text_color(pal.ink_muted)
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .text_size(ts.micro)
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.apply_open_column_filter("", win, cx);
                                            }))
                                            .child(if is_col_filtered {
                                                "取消筛选"
                                            } else {
                                                "清空"
                                            }),
                                    )
                                    .when(total_active_filters > 1, |d| {
                                        d.child(
                                            div()
                                                .id("flt-clear-all-btn")
                                                .cursor_pointer()
                                                .px(px(7.0))
                                                .py(px(4.0))
                                                .rounded(px(6.0))
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .text_color(pal.ink_primary)
                                                })
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_faint)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.open_filter_column = None;
                                                    this.filter_error_msg = None;
                                                    this.apply_action(
                                                        WorkbenchAction::ClearColumnFilters,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("清空全部"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("flt-apply-btn")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let val =
                                            this.column_filter_input.read(cx).value().to_string();
                                        this.apply_open_column_filter(&val, win, cx);
                                    }))
                                    .child("应用筛选"),
                            ),
                    ),
            )
    }

    /// 双击表头展开的「右侧列分布与图表透视舱」（全中文商业级：BarChart 直方图 + 精密箱线分位图示 + PieChart 环形分布图）
    fn render_column_profile_drawer(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(ref loading_name) = self.profile_loading_col
            && self.column_profile.as_ref().map(|p| p.column_name.as_str())
                != Some(loading_name.as_str())
        {
            return div()
                .size_full()
                .bg(pal.surface)
                .border_l_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(vec_icon(IconName::ChartColumn, 22.0, pal.accent))
                .child(
                    div()
                        .text_size(ts.caption)
                        .text_color(pal.ink_muted)
                        .child(format!("正在统计「{}」列分布…", loading_name)),
                )
                .into_any_element();
        }

        let Some(profile) = self.column_profile.clone() else {
            return div().size_full().into_any_element();
        };

        let non_null_pct = if profile.total_rows == 0 {
            0.0
        } else {
            (profile.non_null_count as f64) / (profile.total_rows as f64) * 100.0
        };
        let null_pct = (100.0 - non_null_pct).max(0.0);
        let fill_ratio = (non_null_pct / 100.0) as f32;

        let kind_badge = match profile.kind {
            ColumnProfileKind::Numeric => "数值字段",
            ColumnProfileKind::Temporal => "时间字段",
            ColumnProfileKind::Categorical => "分类文本字段",
        };

        let focused_tbl = self.snapshot.focused_table.clone();
        let sens_col_name = profile.column_name.clone();
        let next_sens = profile.sensitivity.cycle_next();

        div()
            .size_full()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            // 抽屉顶栏
            .child(
                div()
                    .h(px(42.0))
                    .px(px(14.0))
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex_shrink_0()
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
                            .child(vec_icon(IconName::ChartColumn, 14.0, pal.accent))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(profile.column_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when_some(focused_tbl, |d, tbl| {
                                let (s_lbl, s_col, s_bg) = match profile.sensitivity {
                                    SensitivityLevel::Secret => {
                                        ("涉密", pal.amber_warn, pal.amber_soft)
                                    }
                                    SensitivityLevel::Sensitive => {
                                        ("敏感", pal.accent, pal.accent_soft)
                                    }
                                    SensitivityLevel::Public => {
                                        ("公开", pal.ink_muted, pal.surface)
                                    }
                                };
                                d.child(
                                    div()
                                        .id("prof-sens-toggle")
                                        .cursor_pointer()
                                        .px(px(6.5))
                                        .py(px(2.0))
                                        .rounded(px(4.5))
                                        .bg(s_bg)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(s_col)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnSensitivity {
                                                    table: tbl.clone(),
                                                    column: sens_col_name.clone(),
                                                    level: next_sens,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.request_column_profile(sens_col_name.clone(), cx);
                                        }))
                                        .child(s_lbl),
                                )
                            })
                            .child(
                                div()
                                    .id("close-col-profile")
                                    .cursor_pointer()
                                    .p(px(3.5))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.column_profile = None;
                                        this.profile_loading_col = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                            ),
                    ),
            )
            // 可滚动内容区
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(14.0))
                    .pb(px(124.0))
                    .flex()
                    .flex_col()
                    .gap(px(15.0))
                    // 字段元数据条
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(format!("{} · {}", kind_badge, profile.data_type))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .child(format!("耗时 {} 毫秒", profile.elapsed_ms)),
                            ),
                    )
                    // 完整度与三项核心指标卡
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.micro)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child("数据完整度"),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.jade_ok)
                                            .child(format!("{:.1}%", non_null_pct)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(pal.surface)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fill_ratio.clamp(0.0, 1.0)))
                                            .rounded_full()
                                            .bg(pal.jade_ok),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(7.0))
                                    .child(Self::render_kpi_cell(
                                        "总行数",
                                        format_cn_rows(profile.total_rows),
                                        pal,
                                        ts,
                                    ))
                                    .child(Self::render_kpi_cell(
                                        "唯一值",
                                        format_cn_rows(profile.distinct_count),
                                        pal,
                                        ts,
                                    ))
                                    .child(Self::render_kpi_cell(
                                        "空值率",
                                        format!("{:.1}%", null_pct),
                                        pal,
                                        ts,
                                    )),
                            ),
                    )
                    // 按字段类型呈现交互式图表 + 精密分布矩阵
                    .child(self.render_profile_distribution_section(&profile, pal, ts, cx)),
            )
            .into_any_element()
    }

    fn render_profile_distribution_section(
        &self,
        profile: &ColumnProfile,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match profile.kind {
            ColumnProfileKind::Numeric => {
                let buckets = profile.buckets.clone();
                let accent = pal.accent;
                let chart_key = format!("num-{}-{}", profile.column_name, profile.total_rows);
                let chart_el: AnyElement = if !buckets.is_empty() {
                    div()
                        .w_full()
                        .h(px(168.0))
                        .p(px(10.0))
                        .rounded(px(10.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.border)
                        .child(
                            BarChart::new(buckets)
                                .id("num-hist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(accent.opacity(0.32), 0.0),
                                        linear_color_stop(accent, 1.0),
                                    ]
                                })
                                .corner_radii(Corners::all(px(3.0)))
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .grid(true)
                                .tooltip_title(|b| SharedString::from(b.detail.clone()))
                                .tooltip_value(|b, _| {
                                    SharedString::from(format!(
                                        "{} 行（占比 {:.1}%）",
                                        b.count,
                                        b.share * 100.0
                                    ))
                                }),
                        )
                        .into_any_element()
                } else {
                    div().into_any_element()
                };

                // 精密箱线分位区间可视化图（最小值 — [ P25 ┃ 中位数 ┃ P75 ] — 最大值）
                let box_plot_el = profile.numeric.as_ref().map(|m| {
                    let span = (m.max - m.min).abs().max(1e-9);
                    let p25_r = (((m.p25 - m.min) / span) as f32).clamp(0.0, 1.0);
                    let med_r = (((m.median - m.min) / span) as f32).clamp(0.0, 1.0);
                    let p75_r = (((m.p75 - m.min) / span) as f32).clamp(p25_r, 1.0);
                    let iqr_w = (p75_r - p25_r).max(0.03);

                    div()
                        .p(px(12.0))
                        .rounded(px(10.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child("分位箱线区间"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_color(pal.accent)
                                        .child(format!("中位 {}", Self::fmt_stat(m.median))),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(22.0))
                                .relative()
                                .flex()
                                .items_center()
                                // 须线全轴
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(2.0))
                                        .rounded_full()
                                        .bg(pal.border_strong),
                                )
                                // 左端最小值刻度
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .w(px(2.0))
                                        .h(px(10.0))
                                        .rounded_full()
                                        .bg(pal.ink_muted),
                                )
                                // 右端最大值刻度
                                .child(
                                    div()
                                        .absolute()
                                        .right_0()
                                        .w(px(2.0))
                                        .h(px(10.0))
                                        .rounded_full()
                                        .bg(pal.ink_muted),
                                )
                                // 四分位 IQR 箱体
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(p25_r))
                                        .w(relative(iqr_w.min(1.0 - p25_r)))
                                        .h(px(14.0))
                                        .rounded(px(3.5))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent),
                                )
                                // 中位数高亮标尺
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(med_r.min(0.985)))
                                        .w(px(2.5))
                                        .h(px(18.0))
                                        .rounded_full()
                                        .bg(pal.accent),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.0))
                                .text_color(pal.ink_muted)
                                .child(format!("最小 {}", Self::fmt_stat(m.min)))
                                .child(format!("P25 {}", Self::fmt_stat(m.p25)))
                                .child(format!("P75 {}", Self::fmt_stat(m.p75)))
                                .child(format!("最大 {}", Self::fmt_stat(m.max))),
                        )
                });

                let metrics_grid = profile.numeric.as_ref().map(|m| {
                    let rows = [
                        ("最小值", Self::fmt_stat(m.min), "最大值", Self::fmt_stat(m.max)),
                        ("25% 分位", Self::fmt_stat(m.p25), "75% 分位", Self::fmt_stat(m.p75)),
                        ("中位数", Self::fmt_stat(m.median), "均值", Self::fmt_stat(m.mean)),
                        ("总计", Self::fmt_stat(m.sum), "标准差", Self::fmt_stat(m.std_dev)),
                    ];
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .children(rows.into_iter().map(|(l1, v1, l2, v2)| {
                            div()
                                .flex()
                                .gap(px(7.0))
                                .child(Self::render_stat_box(l1, v1, pal, ts))
                                .child(Self::render_stat_box(l2, v2, pal, ts))
                        }))
                });

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child("数值分布直方图（12 区间）"),
                            )
                            .child(chart_el),
                    )
                    .when_some(box_plot_el, |d, bp| d.child(bp))
                    .when_some(metrics_grid, |d, grid| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("分位与聚合统计"),
                                )
                                .child(grid),
                        )
                    })
                    .into_any_element()
            }
            ColumnProfileKind::Temporal => {
                let buckets = profile.buckets.clone();
                let pulse = pal.pulse;
                let col_for_gran = profile.column_name.clone();
                let col_for_filter = profile.column_name.clone();
                let active_req = profile
                    .temporal
                    .as_ref()
                    .map(|t| t.requested_granularity)
                    .unwrap_or(TemporalGranularity::Auto);
                let active_resolved = profile
                    .temporal
                    .as_ref()
                    .map(|t| t.active_granularity)
                    .unwrap_or(TemporalGranularity::Month);

                let chart_key = format!(
                    "ts-{}-{}-{:?}",
                    profile.column_name, profile.total_rows, active_resolved
                );
                let chart_el: AnyElement = if !buckets.is_empty() {
                    div()
                        .w_full()
                        .h(px(168.0))
                        .p(px(10.0))
                        .rounded(px(10.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.border)
                        .child(
                            BarChart::new(buckets.clone())
                                .id("temporal-dist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(pulse.opacity(0.32), 0.0),
                                        linear_color_stop(pulse, 1.0),
                                    ]
                                })
                                .corner_radii(Corners::all(px(3.0)))
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .grid(true)
                                .tooltip_title(|b| SharedString::from(b.detail.clone()))
                                .tooltip_value(|b, _| {
                                    SharedString::from(format!(
                                        "{} 行（占比 {:.1}%）",
                                        b.count,
                                        b.share * 100.0
                                    ))
                                }),
                        )
                        .into_any_element()
                } else {
                    div().into_any_element()
                };

                // 分段粒度切换胶囊条（自动 / 年 / 季 / 月 / 周 / 日 / 时）
                let gran_strip = div()
                    .p(px(3.0))
                    .rounded_full()
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(2.0))
                    .children(
                        TemporalGranularity::ALL_CHOICES
                            .into_iter()
                            .enumerate()
                            .map(|(i, gran)| {
                                let selected = active_req == gran;
                                let cname = col_for_gran.clone();
                                div()
                                    .id(("tm-gran-btn", i))
                                    .cursor_pointer()
                                    .flex_1()
                                    .py(px(4.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.5))
                                    .when(selected, |d| {
                                        d.bg(pal.pulse)
                                            .text_color(rgb(0xFFFFFF))
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!selected, |d| {
                                        d.text_color(pal.ink_muted)
                                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_column_profile_with_granularity(
                                            cname.clone(),
                                            gran,
                                            cx,
                                        );
                                    }))
                                    .child(gran.short_label_cn())
                            }),
                    );

                // 周内节律迷你热力条（周一 ~ 周日）
                let weekday_card = profile.temporal.as_ref().and_then(|tm| {
                    let max_d = tm.weekday_counts.iter().copied().max().unwrap_or(0);
                    if max_d == 0 {
                        return None;
                    }
                    let day_labels = ["一", "二", "三", "四", "五", "六", "日"];
                    Some(
                        div()
                            .p(px(11.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.micro)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child("周内分布节律"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child("周一至周日"),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(62.0))
                                    .flex()
                                    .items_end()
                                    .gap(px(6.0))
                                    .children((0..7).map(|idx| {
                                        let cnt = tm.weekday_counts[idx];
                                        let h_px = ((cnt as f32 / max_d as f32) * 38.0).max(4.0);
                                        let is_weekend = idx >= 5;
                                        let bar_col = if is_weekend {
                                            pal.pulse
                                        } else {
                                            pal.accent
                                        };
                                        let tip = format!("周{}：{} 行", day_labels[idx], cnt);
                                        div()
                                            .id(("tm-dow-bar", idx))
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .justify_end()
                                            .gap(px(4.0))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(tip.clone()).build(window, cx)
                                            })
                                            .child(
                                                div()
                                                    .w(px(14.0))
                                                    .h(px(h_px))
                                                    .rounded_t(px(4.0))
                                                    .bg(bar_col.opacity(if cnt == max_d {
                                                        0.95
                                                    } else {
                                                        0.55
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .text_color(if is_weekend {
                                                        pal.pulse
                                                    } else {
                                                        pal.ink_muted
                                                    })
                                                    .child(day_labels[idx]),
                                            )
                                    })),
                            ),
                    )
                });

                // 可点击时间段明细（最多展示前 10 个核心时段，轻点直接筛选该时段）
                let max_b_cnt = buckets.iter().map(|b| b.count).max().unwrap_or(1).max(1);
                let period_list_el: Option<Div> = if !buckets.is_empty() {
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child("按时段快速筛选（点击直滤）"),
                            )
                            .children(buckets.iter().take(10).enumerate().map(|(i, b)| {
                                let ratio = (b.count as f32 / max_b_cnt as f32).clamp(0.03, 1.0);
                                let flt = b.filter_expr.clone();
                                let cname = col_for_filter.clone();
                                div()
                                    .id(("tm-period-row", i))
                                    .when(flt.is_some(), |d| {
                                        d.cursor_pointer().hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .border_color(pal.pulse_border)
                                        })
                                    })
                                    .p(px(7.5))
                                    .rounded(px(7.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.5))
                                    .when_some(flt, |d, expr| {
                                        d.on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnFilter {
                                                    column: cname.clone(),
                                                    expression: Some(expr.clone()),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(b.detail.clone()),
                                            )
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "{}（{:.1}%）",
                                                        b.count,
                                                        b.share * 100.0
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(4.0))
                                            .rounded_full()
                                            .bg(pal.surface)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio))
                                                    .rounded_full()
                                                    .bg(pal.pulse),
                                            ),
                                    )
                            })),
                    )
                } else {
                    None
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    // 粒度切换分段胶囊条
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_muted)
                                            .child("时间分布粒度"),
                                    )
                                    .when(active_req == TemporalGranularity::Auto, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.pulse)
                                                .child(format!(
                                                    "已自动按{}聚合",
                                                    active_resolved.short_label_cn()
                                                )),
                                        )
                                    }),
                            )
                            .child(gran_strip),
                    )
                    // 时间趋势柱图
                    .child(chart_el)
                    // 跨度、周期数、峰值与边界
                    .when_some(profile.temporal.clone(), |d, tm| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(7.0))
                                .child(Self::render_stat_box(
                                    "时间跨度",
                                    tm.span_human,
                                    pal,
                                    ts,
                                ))
                                .child(Self::render_stat_box(
                                    "覆盖周期",
                                    format!("{} {}", tm.period_count, active_resolved.unit_cn()),
                                    pal,
                                    ts,
                                )),
                        )
                        .when(!tm.peak_label.is_empty(), |d2| {
                            d2.child(Self::render_stat_box(
                                "峰值时段",
                                format!("{} · {} 行", tm.peak_label, tm.peak_count),
                                pal,
                                ts,
                            ))
                        })
                        .when_some(weekday_card, |d2, wc| d2.child(wc))
                        .when_some(period_list_el, |d2, pl| d2.child(pl))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("起止时间边界"),
                                )
                                .child(Self::render_stat_box("最早时间", tm.min_val, pal, ts))
                                .child(Self::render_stat_box("最晚时间", tm.max_val, pal, ts)),
                        )
                    })
                    .into_any_element()
            }
            ColumnProfileKind::Categorical => {
                let col_for_filter = profile.column_name.clone();
                let is_secret = profile.sensitivity == SensitivityLevel::Secret;
                let max_cnt = profile
                    .buckets
                    .iter()
                    .map(|b| b.count)
                    .max()
                    .unwrap_or(1)
                    .max(1);

                // 组装环形占比图数据（前 5 项 + 其余合并为「其他」）
                let slice_colors: [Hsla; 6] = [
                    pal.accent,
                    pal.pulse,
                    pal.jade_ok,
                    pal.amber_warn,
                    rgb(0xEC4899).into(),
                    pal.ink_faint,
                ];
                let mut pie_slices: Vec<CategoryPieSlice> = profile
                    .buckets
                    .iter()
                    .take(5)
                    .enumerate()
                    .map(|(i, b)| CategoryPieSlice {
                        label: b.detail.clone(),
                        count: b.count,
                        share: b.share,
                        color: slice_colors[i % 5],
                    })
                    .collect();
                let top_sum: u64 = pie_slices.iter().map(|s| s.count).sum();
                if profile.non_null_count > top_sum {
                    let other_cnt = profile.non_null_count - top_sum;
                    let other_share = (other_cnt as f64) / (profile.non_null_count.max(1) as f64);
                    pie_slices.push(CategoryPieSlice {
                        label: "其他值".to_string(),
                        count: other_cnt,
                        share: other_share,
                        color: slice_colors[5],
                    });
                }

                let donut_key = format!("pie-{}-{}", profile.column_name, profile.total_rows);
                let legend_slices = pie_slices.clone();
                let donut_card: Option<Div> = if !pie_slices.is_empty() {
                    Some(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div().size(px(124.0)).flex_shrink_0().child(
                                    PieChart::new(pie_slices)
                                        .id("cat-donut-chart")
                                        .appear_key(donut_key)
                                        .inner_radius_ratio(0.60)
                                        .pad_angle(0.035)
                                        .value(|s| s.count as f32)
                                        .color(|s| s.color)
                                        .tooltip_name(|s| SharedString::from(s.label.clone()))
                                        .tooltip_value(|s, _, _| {
                                            SharedString::from(format!(
                                                "{} 行（{:.1}%）",
                                                s.count,
                                                s.share * 100.0
                                            ))
                                        }),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.5))
                                    .children(legend_slices.into_iter().map(|s| {
                                        div()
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
                                                    .gap(px(5.5))
                                                    .child(
                                                        div()
                                                            .size(px(7.0))
                                                            .flex_shrink_0()
                                                            .rounded_full()
                                                            .bg(s.color),
                                                    )
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_primary)
                                                            .child(s.label),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!("{:.1}%", s.share * 100.0)),
                                            )
                                    })),
                            ),
                    )
                } else {
                    None
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .when_some(donut_card, |d, card| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("高频占比环形图"),
                                )
                                .child(card),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child(if is_secret {
                                        format!(
                                            "高频值排行 · 共 {} 种唯一值",
                                            profile.distinct_count
                                        )
                                    } else {
                                        format!(
                                            "高频值排行 · {} 种唯一值（点击可筛选）",
                                            profile.distinct_count
                                        )
                                    }),
                            )
                            .children(profile.buckets.iter().enumerate().map(|(i, b)| {
                                let ratio = (b.count as f32) / (max_cnt as f32);
                                let filter_val = b.detail.clone();
                                let col_target = col_for_filter.clone();
                                let bar_color = slice_colors[i.min(4)];
                                div()
                                    .id(("cat-dist-row", i))
                                    .when(!is_secret, |d| {
                                        d.cursor_pointer().hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .border_color(pal.accent_border)
                                        })
                                    })
                                    .p(px(8.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .when(!is_secret, |d| {
                                        d.on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnFilter {
                                                    column: col_target.clone(),
                                                    expression: Some(format!("={}", filter_val)),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                    })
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
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .w(px(16.0))
                                                            .text_size(px(10.0))
                                                            .font_family(mono_font_family())
                                                            .text_color(pal.ink_faint)
                                                            .child(format!("{}", i + 1)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .overflow_hidden()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.ink_primary)
                                                            .child(b.detail.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "{}（{:.1}%）",
                                                        b.count,
                                                        b.share * 100.0
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(4.5))
                                            .rounded_full()
                                            .bg(pal.surface)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio.clamp(0.02, 1.0)))
                                                    .rounded_full()
                                                    .bg(bar_color),
                                            ),
                                    )
                            })),
                    )
                    .when_some(profile.text_len.clone(), |d, tl| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("文本长度统计"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(7.0))
                                        .child(Self::render_kpi_cell(
                                            "最短",
                                            format!("{} 字", tl.min_chars),
                                            pal,
                                            ts,
                                        ))
                                        .child(Self::render_kpi_cell(
                                            "平均",
                                            format!("{:.1} 字", tl.avg_chars),
                                            pal,
                                            ts,
                                        ))
                                        .child(Self::render_kpi_cell(
                                            "最长",
                                            format!("{} 字", tl.max_chars),
                                            pal,
                                            ts,
                                        )),
                                ),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn render_kpi_cell(label: &'static str, val: String, pal: InkPalette, ts: TypeScale) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .p(px(8.0))
            .rounded(px(7.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .gap(px(2.5))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .overflow_hidden()
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(val),
            )
    }

    fn render_stat_box(label: &'static str, val: String, pal: InkPalette, ts: TypeScale) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.5))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .gap(px(2.5))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .overflow_hidden()
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(val),
            )
    }

    fn fmt_stat(v: f64) -> String {
        if v.abs() >= 100_000_000.0 {
            format!("{:.2}亿", v / 100_000_000.0)
        } else if (v - v.round()).abs() < 1e-6 && v.abs() < 1_000_000_000.0 {
            format!("{:.0}", v)
        } else {
            format!("{:.2}", v)
        }
    }

    /// 极简全中文底部状态栏（体量统计 + 当前活跃筛选/多重排序状态一目了然 + 首行/末行快跳）
    fn render_sheet_status_footer(
        &self,
        page: SheetPage,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_rows = page.total_rows as usize;
        let filter_summary: Option<String> = if page.active_filters.is_empty() {
            None
        } else {
            Some(
                page.active_filters
                    .iter()
                    .map(|f| f.display_chip.as_str())
                    .collect::<Vec<_>>()
                    .join(" · "),
            )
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
                            .child(format!(
                                "共 {} · {} 列",
                                format_cn_rows(page.total_rows),
                                page.columns.len()
                            )),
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
                                    this.sheet_scroll_handle
                                        .scroll_to_item(0, ScrollStrategy::Top);
                                    cx.notify();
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
                                    this.sheet_scroll_handle
                                        .scroll_to_item(last_ix, ScrollStrategy::Bottom);
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::ArrowDownToLine, 10.5, pal.ink_muted))
                                .child("末行"),
                        )
                    }),
            )
    }
}
