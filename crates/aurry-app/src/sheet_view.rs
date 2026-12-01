use std::ops::Range;

use aurry_core::DEFAULT_SHEET_WINDOW;
use aurry_proto::{
    CompletionKind, MutationKind, MutationPreview, SensitivityLevel, SheetColumn, SheetPage,
    SpatialStage, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_query, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Editor;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_keycap, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

const ROW_NUM_GUTTER_WIDTH: f32 = 62.0;

impl AurryWorkspace {
    pub(crate) fn effective_col_width(
        &self,
        col: &SheetColumn,
        sample_rows: &[Vec<Option<String>>],
        col_idx: usize,
    ) -> f32 {
        if let Some(&custom) = self.col_widths.get(&col.name) {
            return custom.clamp(84.0, 560.0);
        }
        let mut max_w = visual_char_width(&col.name) + 6;
        for row in sample_rows.iter().take(28) {
            if let Some(Some(val)) = row.get(col_idx) {
                max_w = max_w.max(visual_char_width(val));
            }
        }
        ((max_w as f32) * 7.6 + 44.0).clamp(116.0, 310.0)
    }

    pub(crate) fn normalized_selection_rect(&self) -> Option<(usize, usize, usize, usize)> {
        let (r1, c1) = self.selection_anchor?;
        let (r2, c2) = self.selection_focus.unwrap_or((r1, c1));
        Some((r1.min(r2), r1.max(r2), c1.min(c2), c1.max(c2)))
    }

    pub(crate) fn copy_selection_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let Some((r_min, r_max, c_min, c_max)) = self.normalized_selection_rect() else {
            return;
        };
        let win_start = page.offset as usize;
        let win_end = win_start + page.rows.len();
        let start_r = r_min.max(win_start);
        let end_r = r_max.min(win_end.saturating_sub(1));
        if start_r > end_r || page.rows.is_empty() {
            return;
        }

        let mut lines = Vec::new();
        for global_r in start_r..=end_r {
            let local_r = global_r - win_start;
            if let Some(row) = page.rows.get(local_r) {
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
            }
        }
        let cell_count = (end_r - start_r + 1) * (c_max - c_min + 1);
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        self.partner_whisper = Some(format!(
            "已将选中的 {} 个单元格复制至剪贴板（TSV 制表符格式，可直接粘贴至表格或对话）。",
            cell_count
        ));
        cx.notify();
    }

    fn compute_selection_summary(&self, page: &SheetPage) -> Option<String> {
        let (r_min, r_max, c_min, c_max) = self.normalized_selection_rect()?;
        let count = (r_max - r_min + 1) * (c_max - c_min + 1);
        if count <= 1 {
            return None;
        }
        let win_start = page.offset as usize;
        let win_end = win_start + page.rows.len();
        let mut num_count = 0usize;
        let mut num_sum = 0.0f64;

        for global_r in r_min.max(win_start)..=r_max.min(win_end.saturating_sub(1)) {
            if let Some(row) = page.rows.get(global_r - win_start) {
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

    pub(crate) fn render_sheet_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db_title = self.snapshot.workspace_kind.display_title();
        let (schema_prefix, table_title) = match &self.snapshot.focused_table {
            Some(t) if t.schema != "main" => (Some(t.schema.clone()), t.name.clone()),
            Some(t) => (None, t.name.clone()),
            None => (None, "即时查询视图".to_string()),
        };

        let page_opt = self.snapshot.sheet_page.clone();
        let pending_mut = self.snapshot.pending_mutation.clone();

        let stats_badge = page_opt
            .as_ref()
            .map(|p| {
                format!(
                    "{} · {} 列 · {} ms",
                    format_cn_rows(p.total_rows),
                    p.columns.len(),
                    p.elapsed_ms
                )
            })
            .unwrap_or_default();

        let selection_summary = page_opt
            .as_ref()
            .and_then(|p| self.compute_selection_summary(p));

        div()
            .size_full()
            .flex()
            .flex_col()
            // 1. 极简精工天际线（46px）
            .child(
                div()
                    .h(px(46.0))
                    .w_full()
                    .px(px(22.0))
                    .bg(pal.surface)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    // 左侧：返回册页画卷 + 面包屑 + 行列耗时等宽微章
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("sheet-back-to-folio")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .hover(|s| s.border_color(pal.border_strong).bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.apply_action(
                                            WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                            "用户",
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::ArrowLeft, 13.0, pal.ink_secondary))
                                    .child(db_title),
                            )
                            .when_some(schema_prefix, |el, sc| {
                                el.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .bg(pal.surface_subtle)
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(sc),
                                )
                            })
                            .child(
                                div()
                                    .text_size(ts.title_md)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(table_title),
                            )
                            .when(!stats_badge.is_empty(), |el| {
                                el.child(
                                    div()
                                        .pl(px(4.0))
                                        .font_features(tabular_nums())
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(stats_badge),
                                )
                            }),
                    )
                    // 中部：选区实时求和胶囊 / 筛选排序视图签 / 撤回修改签
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when_some(selection_summary, |el, sel_txt| {
                                el.child(
                                    div()
                                        .px(px(12.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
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
                                                .gap(px(4.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.copy_selection_to_clipboard(cx);
                                                }))
                                                .child(vec_icon(IconName::Copy, 11.5, pal.accent))
                                                .child("复制"),
                                        ),
                                )
                            })
                            .when_some(
                                page_opt.as_ref().and_then(|p| p.summary_tag.clone()),
                                |el, tag| {
                                    el.child(
                                        div()
                                            .px(px(11.0))
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .text_size(ts.caption)
                                            .child(vec_icon(IconName::Sparkles, 12.0, pal.accent))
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
                                                        .pl(px(4.0))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .text_color(pal.accent)
                                                        .hover(|s| s.text_color(pal.ink_primary))
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.apply_action(
                                                                    WorkbenchAction::ResetSheetToBaseTable,
                                                                    "用户",
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(vec_icon(
                                                            IconName::RotateCcw,
                                                            11.5,
                                                            pal.accent,
                                                        ))
                                                        .child("还原全表"),
                                                )
                                            }),
                                    )
                                },
                            )
                            .when(
                                self.snapshot.can_undo_mutation && pending_mut.is_none(),
                                |el| {
                                    el.child(
                                        div()
                                            .id("sheet-undo-mutation-btn")
                                            .cursor_pointer()
                                            .px(px(10.0))
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(pal.amber_soft)
                                            .border_1()
                                            .border_color(pal.amber_warn)
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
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
                                                    Some("已为你无损撤回最近一次数据修改。".into());
                                            }))
                                            .child(vec_icon(IconName::Undo2, 12.0, pal.amber_warn))
                                            .child("撤回修改"),
                                    )
                                },
                            ),
                    )
                    // 右侧：「所见即 SQL」代码舱开合键 + 深浅主题 + 安全印章
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .id("toggle-sql-pane")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .when(self.sql_pane_open, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_color(pal.accent_border)
                                            .text_color(pal.accent)
                                    })
                                    .when(!self.sql_pane_open, |d| {
                                        d.bg(pal.surface)
                                            .border_color(pal.border)
                                            .text_color(pal.ink_secondary)
                                            .hover(|s| s.border_color(pal.border_strong).bg(pal.surface_subtle))
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sql_pane_open = !this.sql_pane_open;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(
                                        IconName::CodeXml,
                                        13.5,
                                        if self.sql_pane_open {
                                            pal.accent
                                        } else {
                                            pal.ink_secondary
                                        },
                                    ))
                                    .child("所见即 SQL")
                                    .child(render_keycap("⌘/", pal, ts)),
                            )
                            .child(self.render_theme_toggle_btn(pal, cx))
                            .child(self.render_security_seal(pal, ts, cx)),
                    ),
            )
            // 2. 按需掀开的「所见即 SQL」代码舱（含拼音首字母 Schema/列实时补全带）
            .when(self.sql_pane_open, |el| {
                el.child(self.render_sql_chamber(pal, ts, cx))
            })
            // 3. 当存在 UPDATE / DELETE 变更预演时，切换为「原地逐格对比预演」审阅态；否则渲染百万行虚拟账册
            .child(if let Some(preview) = pending_mut {
                self.render_mutation_diff_stage(preview, pal, ts, cx)
                    .into_any_element()
            } else if let Some(page) = page_opt {
                self.render_virtualized_sheet_grid(page, pal, ts, cx)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(pal.ink_muted)
                    .child("尚未加载表数据")
                    .into_any_element()
            })
    }

    /// 「所见即 SQL」代码舱 + 拼音首字母补全条
    fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur_sql = self.sql_editor.read(cx).value().to_string();
        // 提取光标末尾正在输入的标识符词根用于即时拼音/原文过滤补全
        let last_token = cur_sql
            .split(|c: char| c.is_whitespace() || [',', '(', ')', '=', ';', '.'].contains(&c))
            .next_back()
            .unwrap_or("")
            .trim_matches('"');

        let completion_chips: Vec<AnyElement> = self
            .snapshot
            .completions
            .iter()
            .filter(|item| {
                matches_pinyin_query(
                    &item.display_name,
                    &item.pinyin_initials,
                    &item.pinyin_full,
                    last_token,
                )
            })
            .take(10)
            .enumerate()
            .map(|(idx, item)| {
                let insert_sql = item.insert_sql.clone();
                let icon = match item.kind {
                    CompletionKind::Table => IconName::Table2,
                    CompletionKind::Column => IconName::Columns3,
                    CompletionKind::Schema => IconName::Layers,
                };
                div()
                    .id(("sql-comp-chip", idx))
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .hover(|s| s.border_color(pal.accent).bg(pal.accent_soft))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let snippet = insert_sql.clone();
                        this.sql_editor.update(cx, |ed, cx| {
                            let existing = ed.value().to_string();
                            let next = if existing.ends_with(' ') || existing.is_empty() {
                                format!("{}{}", existing, snippet)
                            } else {
                                format!("{} {}", existing, snippet)
                            };
                            ed.set_value(next, win, cx);
                        });
                        cx.notify();
                    }))
                    .child(vec_icon(icon, 11.5, pal.accent))
                    .child(
                        div()
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(item.display_name.clone()),
                    )
                    .when(!item.pinyin_initials.is_empty(), |d| {
                        d.child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child(item.pinyin_initials.clone()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .w_full()
            .bg(pal.surface_subtle)
            .border_b_1()
            .border_color(pal.border)
            .px(px(22.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .rounded(px(9.0))
                    .bg(pal.surface)
                    .overflow_hidden()
                    .child(Editor::new(&self.sql_editor).h(px(116.0)).bordered(true)),
            )
            .when_some(self.last_sql_error.clone(), |el, err_msg| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded(px(7.5))
                        .bg(pal.cinnabar_soft)
                        .border_1()
                        .border_color(pal.cinnabar_danger)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .text_size(ts.caption)
                        .text_color(pal.cinnabar_danger)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(vec_icon(
                                    IconName::TriangleAlert,
                                    13.5,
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
                                .child(vec_icon(IconName::X, 13.0, pal.cinnabar_danger)),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("点选插入（支持拼音首字母筛选）："),
                            )
                            .children(completion_chips),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("UPDATE / DELETE 自动进入安全对比预演"),
                            )
                            .child(
                                div()
                                    .id("run-sql-btn")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(6.0))
                                    .rounded(px(7.5))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_color(gpui_kit::white())
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run_sql_editor_contents(window, cx);
                                    }))
                                    .child(vec_icon(IconName::Play, 12.0, gpui_kit::white()))
                                    .child("运行 SQL  ⌘↵"),
                            ),
                    ),
            )
    }

    /// 原地修改预演审阅视图（旧值 → 新值逐格绿色高亮 / 待删除行朱砂柔化）
    fn render_mutation_diff_stage(
        &self,
        preview: MutationPreview,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kind_label = match preview.kind {
            MutationKind::Update => format!(
                "变更预演：即将更新《{}》中的 {} 行数据（尚未写入磁盘或原表）",
                preview.target_table.name, preview.updated_rows
            ),
            MutationKind::Delete => format!(
                "删除预演：即将从《{}》移除 {} 行数据（尚未生效，请审阅核对）",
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
        let total_w: f32 = ROW_NUM_GUTTER_WIDTH + col_px_widths.iter().sum::<f32>();

        let cols_for_rows = cols.clone();
        let widths_for_rows = col_px_widths.clone();

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            // 1. 琥珀色安全审阅横幅：[ ✓ 确认生效 ] · [ 另存为新表 ] · [ × 放弃 ]
            .child(
                div()
                    .w_full()
                    .px(px(22.0))
                    .py(px(11.0))
                    .bg(pal.amber_soft)
                    .border_b_1()
                    .border_color(pal.amber_warn)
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
                                    .child(format!("预演耗时 {} ms", preview.elapsed_ms)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .id("diff-cancel-btn")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(5.5))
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
                                    .px(px(13.0))
                                    .py(px(5.5))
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
                                            "已将修改结果另存为新表《{}》，原底册保持原样。",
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
                                    .px(px(14.0))
                                    .py(px(5.5))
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
                                        this.partner_whisper = Some(
                                            "修改已正式生效，并已为你自动留存会话级撤回点。".into(),
                                        );
                                    }))
                                    .child(vec_icon(IconName::Check, 13.0, gpui_kit::white()))
                                    .child("确认生效"),
                            ),
                    ),
            )
            // 2. 差异对比表网格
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
                    .id("diff-h-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_x_scrollbar()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h_full()
                            .min_w_full()
                            .w(px(total_w))
                            .flex()
                            .flex_col()
                            // 表头
                            .child(
                                div()
                                    .h(ts.header_height)
                                    .w_full()
                                    .flex_shrink_0()
                                    .bg(pal.surface_subtle)
                                    .border_b_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .child(
                                        div()
                                            .w(px(ROW_NUM_GUTTER_WIDTH))
                                            .flex_shrink_0()
                                            .px(px(10.0))
                                            .border_r_1()
                                            .border_color(pal.hairline)
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .font_family(mono_font_family())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("原行号"),
                                    )
                                    .children(cols.iter().enumerate().map(|(i, col)| {
                                        div()
                                            .w(px(col_px_widths[i]))
                                            .flex_shrink_0()
                                            .px(px(12.0))
                                            .border_r_1()
                                            .border_color(pal.hairline)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(col.name.clone())
                                    })),
                            )
                            // 虚拟化差异列表
                            .child(
                                uniform_list(
                                    "sheet-diff-virtual-list",
                                    row_count,
                                    move |range: Range<usize>, _win, _cx| {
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
                                                            .flex_shrink_0()
                                                            .px(px(10.0))
                                                            .border_r_1()
                                                            .border_color(pal.hairline)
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
                                                    .children(
                                                        cols_for_rows.iter().enumerate().map(
                                                            |(c_i, col)| {
                                                                let cell = &drow.cells[c_i];
                                                                let w = widths_for_rows[c_i];
                                                                let old_txt = cell
                                                                    .old_val
                                                                    .clone()
                                                                    .unwrap_or_else(|| "—".into());
                                                                let new_txt = cell
                                                                    .new_val
                                                                    .clone()
                                                                    .unwrap_or_else(|| "—".into());

                                                                div()
                                                                    .w(px(w))
                                                                    .flex_shrink_0()
                                                                    .px(px(11.0))
                                                                    .border_r_1()
                                                                    .border_color(pal.hairline)
                                                                    .when(cell.changed, |d| {
                                                                        d.bg(pal.jade_soft)
                                                                    })
                                                                    .overflow_hidden()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(6.0))
                                                                    .when(col.is_numeric, |d| {
                                                                        d.justify_end()
                                                                            .font_features(
                                                                                tabular_nums(),
                                                                            )
                                                                    })
                                                                    .child(if is_del {
                                                                        div()
                                                                            .text_size(ts.cell)
                                                                            .text_color(
                                                                                pal.cinnabar_danger,
                                                                            )
                                                                            .child(old_txt)
                                                                            .into_any_element()
                                                                    } else if cell.changed {
                                                                        div()
                                                                            .flex()
                                                                            .items_center()
                                                                            .gap(px(5.0))
                                                                            .child(
                                                                                div()
                                                                                    .text_size(
                                                                                        ts.caption,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.ink_muted,
                                                                                    )
                                                                                    .child(old_txt),
                                                                            )
                                                                            .child(vec_icon(
                                                                                IconName::ArrowRight,
                                                                                11.0,
                                                                                pal.jade_ok,
                                                                            ))
                                                                            .child(
                                                                                div()
                                                                                    .text_size(
                                                                                        ts.cell,
                                                                                    )
                                                                                    .font_weight(
                                                                                        FontWeight::SEMIBOLD,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.jade_ok,
                                                                                    )
                                                                                    .child(new_txt),
                                                                            )
                                                                            .into_any_element()
                                                                    } else {
                                                                        div()
                                                                            .text_size(ts.cell)
                                                                            .text_color(
                                                                                pal.ink_secondary,
                                                                            )
                                                                            .child(old_txt)
                                                                            .into_any_element()
                                                                    })
                                                            },
                                                        ),
                                                    )
                                            })
                                            .collect()
                                    },
                                )
                                .flex_1()
                                .w_full(),
                            )
                            .child(div().h(px(96.0)).w_full().flex_shrink_0()),
                    )
                    .into_any_element()
            })
    }

    /// 120 FPS 百万行虚拟化数据账册（固定置顶列头 + 列宽拖拽热区 + 拼音/数值直排 + 涉密锁切换）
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
        let total_grid_w: f32 = ROW_NUM_GUTTER_WIDTH + col_px_widths.iter().sum::<f32>();

        let header_cells: Vec<AnyElement> = cols
            .iter()
            .enumerate()
            .map(|(c_idx, col)| {
                let col_w = col_px_widths[c_idx];
                let col_name = col.name.clone();
                let col_for_sort = col.name.clone();
                let col_for_sens = col.name.clone();
                let col_for_resize = col.name.clone();
                let tbl_for_sens = focused_tbl.clone();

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
                    // 左半：列名 + 类型微标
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
                    // 右半：涉密等级点击切换印记 + 排序触发键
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
                                    SensitivityLevel::Sensitive => {
                                        (IconName::Shield, pal.accent)
                                    }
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
                    // 右边缘 7px 列宽拖拽调节把手（双击自动适配列宽）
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

        // 多留 3 行底部呼吸空白行以避让悬浮对话镇纸
        let virtual_item_count = total_rows + 3;
        let widths_for_list = col_px_widths.clone();

        div()
            .id("sheet-outer-h-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(pal.surface)
            .overflow_x_scrollbar()
            .flex()
            .flex_col()
            .child(
                div()
                    .h_full()
                    .min_w_full()
                    .w(px(total_grid_w))
                    .flex()
                    .flex_col()
                    // 1. 置顶不动列头带
                    .child(
                        div()
                            .h(ts.header_height)
                            .w_full()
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
                            .children(header_cells),
                    )
                    // 2. 120 FPS 虚拟滚动数据行（滑动自动拉取百万行窗口）
                    .child(
                        uniform_list(
                            "sheet-virtual-rows",
                            virtual_item_count,
                            cx.processor(move |this, range: Range<usize>, window, cx| {
                                let clamped_end = range.end.min(total_rows);
                                if range.start < clamped_end {
                                    this.ensure_sheet_window_covers(
                                        range.start,
                                        clamped_end,
                                        window,
                                        cx,
                                    );
                                }
                                let sel_rect = this.normalized_selection_rect();
                                let cur_page = this.snapshot.sheet_page.as_ref();
                                let win_offset = cur_page.map(|p| p.offset as usize).unwrap_or(0);

                                range
                                    .map(|global_r| {
                                        if global_r >= total_rows {
                                            return div()
                                                .h(ts.row_height)
                                                .w_full()
                                                .bg(pal.canvas)
                                                .into_any_element();
                                        }

                                        let local_opt = global_r
                                            .checked_sub(win_offset)
                                            .and_then(|lr| cur_page?.rows.get(lr));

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
                                                    .border_r_1()
                                                    .border_color(pal.hairline)
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_faint)
                                                    .child((global_r + 1).to_string()),
                                            )
                                            .children(cols.iter().enumerate().map(|(c_idx, col)| {
                                                let w = widths_for_list[c_idx];
                                                let val_opt = local_opt
                                                    .and_then(|r| r.get(c_idx))
                                                    .cloned()
                                                    .flatten();
                                                let col_focused = this.focused_column.as_deref()
                                                    == Some(col.name.as_str());
                                                let in_sel = sel_rect.is_some_and(
                                                    |(r1, r2, c1, c2)| {
                                                        global_r >= r1
                                                            && global_r <= r2
                                                            && c_idx >= c1
                                                            && c_idx <= c2
                                                    },
                                                );
                                                let col_title = col.name.clone();
                                                let full_text = val_opt
                                                    .clone()
                                                    .unwrap_or_else(|| "NULL".into());

                                                div()
                                                    .id(("vcell", global_r * 128 + c_idx))
                                                    .w(px(w))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .px(px(11.0))
                                                    .border_r_1()
                                                    .border_color(pal.hairline)
                                                    .when(in_sel, |d| d.bg(pal.accent_soft))
                                                    .when(!in_sel && col_focused, |d| {
                                                        d.bg(rgba(if pal.is_dark {
                                                            0x6CA6DC0F
                                                        } else {
                                                            0x1F4E7809
                                                        }))
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .when(col.is_numeric, |d| {
                                                        d.justify_end()
                                                            .font_features(tabular_nums())
                                                    })
                                                    .overflow_hidden()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(
                                                            move |this,
                                                                  ev: &MouseDownEvent,
                                                                  _,
                                                                  cx| {
                                                                if ev.click_count >= 2 {
                                                                    this.inspected_cell = Some((
                                                                        col_title.clone(),
                                                                        full_text.clone(),
                                                                    ));
                                                                } else if ev.modifiers.shift
                                                                    && this
                                                                        .selection_anchor
                                                                        .is_some()
                                                                {
                                                                    this.selection_focus =
                                                                        Some((global_r, c_idx));
                                                                } else {
                                                                    this.selection_anchor =
                                                                        Some((global_r, c_idx));
                                                                    this.selection_focus =
                                                                        Some((global_r, c_idx));
                                                                }
                                                                cx.notify();
                                                            },
                                                        ),
                                                    )
                                                    .child(match val_opt {
                                                        None => div()
                                                            .text_size(ts.cell)
                                                            .text_color(pal.ink_faint)
                                                            .child("—"),
                                                        Some(v) => div()
                                                            .overflow_hidden()
                                                            .text_size(ts.cell)
                                                            .text_color(pal.ink_primary)
                                                            .child(v),
                                                    })
                                            }))
                                            .into_any_element()
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.sheet_scroll_handle)
                        .flex_1()
                        .w_full(),
                    ),
            )
    }

    /// 当虚拟列表滚动超出当前内存窗口时，按需静默拉取新窗口（支持百万行丝滑滚动）
    fn ensure_sheet_window_covers(
        &mut self,
        vis_start: usize,
        vis_end: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let loaded_start = page.offset as usize;
        let loaded_end = loaded_start + page.rows.len();
        if vis_start >= loaded_start && vis_end <= loaded_end {
            return;
        }
        let half_pad = (DEFAULT_SHEET_WINDOW as usize) / 3;
        let desired_offset = vis_start.saturating_sub(half_pad) as u64;
        let res = {
            let mut k = self.kernel.lock();
            k.dispatch(
                WorkbenchAction::LoadSheetWindow {
                    offset: desired_offset,
                    limit: DEFAULT_SHEET_WINDOW,
                },
                "系统",
            )
            .and_then(|_| k.snapshot())
        };
        if let Ok(next_snap) = res {
            self.snapshot = next_snap;
            cx.notify();
        }
    }
}
