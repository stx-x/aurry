//! 导出工作台（Export Studio）— 与导入工作台严格对偶的翡翠绿三栏精密工作台：
//! - 左栏（280px）：100% 专注虚拟数据表清单（拼音搜索 + 分区筛选 + 全选/反选/清空 + 120 FPS `uniform_list`）
//! - 中栏（flex_1）：三页签实时画布（WYSIWYG 实时预演 / 字段与逐列脱敏 / 交付蓝图与回执）
//! - 右栏（300px）：独立滚动交付策略检查器（4 场景预设 / 4 格式+动态编解码参数 / 可搜按列智能拆分 / 行数范围与涉密护栏）

use std::ops::Range;
use std::sync::Arc;

use aurry_proto::{
    ExportCsvDelimiter, ExportCsvEncoding, ExportFormat, ExportJsonStyle,
    ExportParquetCompression, FolioTableCard, SpatialStage, TableRef, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::export_studio_tabs::{export_col_included, resolved_export_plan};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;
use crate::workspace_io_studio::{ExportCenterTab, ExportStudioPreset};

impl AurryWorkspace {
    /// 导出工作台精工顶栏（翡翠绿对偶主题：返回 / 库名 / 导出工作台 + 编解码与护栏徽标 + 定位/打开上次产物 + 确认导出）
    pub(crate) fn render_export_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();
        let selected_cards: Vec<&FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .collect();
        let sel_cnt = selected_cards.len();
        let total_rows: u64 = selected_cards.iter().map(|c| c.row_count).sum();
        let cur_fmt = self.io.folio_export_format;
        let is_workbook =
            sel_cnt >= 2 && cur_fmt == ExportFormat::Xlsx && !self.io.folio_export_excel_per_file;
        let active_split = if sel_cnt == 1 {
            self.io.export_split_column.clone().filter(|col| {
                self.io
                    .export_inspect_page
                    .as_ref()
                    .is_some_and(|p| p.columns.iter().any(|c| c.name == *col))
            })
        } else {
            None
        };

        let commit_label = if sel_cnt == 0 {
            "请勾选数据表".to_string()
        } else if let Some(ref sc) = active_split {
            if self.io.export_split_per_file {
                format!("按「{}」拆为独立文件", sc)
            } else {
                format!("按「{}」拆为多 Sheet", sc)
            }
        } else if sel_cnt == 1 {
            format!("导出 {}", cur_fmt.short_name())
        } else if is_workbook {
            format!("合并导出工作簿 ({} 表)", sel_cnt)
        } else {
            format!("分表导出至目录 ({} 表)", sel_cnt)
        };

        let last_path = self
            .snapshot
            .last_export_receipt
            .as_ref()
            .map(|r| r.path.clone())
            .filter(|p| p.exists());

        let codec_tag = self.export_codec_short_tag();

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            // 左段：统一面包屑 + 关键统计胶囊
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
                            .id("exp-back-folio")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| {
                                s.border_color(pal.jade_ok.opacity(0.6))
                                    .bg(pal.surface_hover)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .tooltip(|w, cx| Tooltip::new("返回全部数据表 (ESC)").build(w, cx))
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::ArrowLeft, 12.5, pal.jade_ok))
                            .child("返回"),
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
                            .child(vec_icon(IconName::ArrowUpFromLine, 13.0, pal.jade_ok))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("导出工作台"),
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
                                sel_cnt,
                                total_tables,
                                format_cn_rows(total_rows)
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.5))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pal.jade_soft)
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.jade_ok)
                            .child(codec_tag),
                    ),
            )
            // 右段：上次产物快捷直达 + 确认导出主药丸
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .when_some(last_path, |d, p| {
                        let p_rev = p.clone();
                        let p_open = p;
                        d.child(
                            div()
                                .id("exp-tb-reveal")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .hover(|s| s.bg(pal.surface_hover).border_color(pal.jade_ok.opacity(0.5)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(ts.caption)
                                .text_color(pal.ink_secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reveal_exported_path(&p_rev, cx);
                                }))
                                .child(vec_icon(IconName::FolderOpen, 12.0, pal.jade_ok))
                                .child("定位上次"),
                        )
                        .child(
                            div()
                                .id("exp-tb-open")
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
                                .gap(px(4.0))
                                .text_size(ts.caption)
                                .text_color(pal.ink_secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_exported_path(&p_open, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpRight, 11.5, pal.jade_ok))
                                .child("打开"),
                        )
                    })
                    .child(
                        div()
                            .id("exp-tb-commit")
                            .h(px(27.0))
                            .px(px(13.5))
                            .rounded_full()
                            .bg(if sel_cnt > 0 {
                                pal.jade_ok
                            } else {
                                pal.surface_subtle
                            })
                            .when(sel_cnt > 0, |d| {
                                d.cursor_pointer().hover(|s| s.opacity(0.92))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if sel_cnt > 0 {
                                pal.jade_fg
                            } else {
                                pal.ink_muted
                            })
                            .when(sel_cnt > 0, |d| {
                                d.on_click(cx.listener(|this, _, win, cx| {
                                    this.trigger_studio_export(win, cx);
                                }))
                            })
                            .child(vec_icon(
                                IconName::ArrowUpFromLine,
                                12.5,
                                if sel_cnt > 0 {
                                    pal.jade_fg
                                } else {
                                    pal.ink_muted
                                },
                            ))
                            .child(commit_label),
                    ),
            )
            .into_any_element()
    }

    /// 导出工作台三栏主舞台：左 280px 虚拟表队列 | 中 flex_1 三页签画布 | 右 300px 独立滚动策略检查器
    pub(crate) fn render_export_staging_stage(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_card = self
            .io
            .export_inspected_table
            .as_ref()
            .and_then(|t| {
                self.snapshot
                    .folio_cards
                    .iter()
                    .find(|c| &c.table_ref == t)
            })
            .or_else(|| self.snapshot.folio_cards.first())
            .cloned();

        let selected_cards: Vec<&FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .collect();

        let left_rail = self.render_export_queue_rail(
            active_card.as_ref().map(|c| &c.table_ref),
            pal,
            ts,
            cx,
        );
        let center_stage = self.render_export_center_stage(
            active_card.as_ref(),
            &selected_cards,
            pal,
            ts,
            cx,
        );
        let right_inspector = self.render_export_right_inspector(&selected_cards, pal, ts, cx);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(pal.canvas)
            .flex()
            .child(left_rail)
            .child(center_stage)
            .child(right_inspector)
            .into_any_element()
    }

    /// Zone 1：280px 左栏 — 100% 专注虚拟数据表清单（零底部配置挤压！）
    fn render_export_queue_rail(
        &self,
        active_ref: Option<&TableRef>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let query = self
            .io
            .folio_export_search_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let schema_filter = self.io.export_schema_filter.clone();

        let filtered: Vec<FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| {
                let sc_ok = match &schema_filter {
                    None => true,
                    Some((cat, sc)) => {
                        &c.table_ref.catalog == cat && &c.table_ref.schema == sc
                    }
                };
                if !sc_ok {
                    return false;
                }
                query.is_empty()
                    || matches_pinyin_text(&c.table_ref.name, &query)
                    || matches_pinyin_text(&c.table_ref.schema, &query)
            })
            .cloned()
            .collect();

        let filtered_refs: Vec<TableRef> = filtered.iter().map(|c| c.table_ref.clone()).collect();
        let visible_cnt = filtered.len();
        let sel_cnt = self.io.folio_export_selected.len();
        let total_cnt = self.snapshot.folio_cards.len();
        let sel_rows: u64 = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .map(|c| c.row_count)
            .sum();

        let match_badge = (!query.is_empty()).then(|| format!("{} 表", visible_cnt));
        let cards_arc = Arc::new(filtered);
        let active_owned = active_ref.cloned();
        let selected_set = self.io.folio_export_selected.clone();
        let custom_plan_tables: std::collections::HashSet<TableRef> =
            self.io.export_table_column_plans.keys().cloned().collect();

        // Schema 分区快捷过滤条（仅多分区时展示）
        let show_schema_bar = self.snapshot.schemas.len() > 1;
        let mut schema_pills = div().flex().flex_wrap().items_center().gap(px(4.0));
        if show_schema_bar {
            let all_active = schema_filter.is_none();
            schema_pills = schema_pills.child(
                div()
                    .id("exp-sc-all")
                    .cursor_pointer()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.5))
                    .bg(if all_active {
                        pal.jade_soft
                    } else {
                        pal.surface_subtle
                    })
                    .border_1()
                    .border_color(if all_active {
                        pal.jade_ok.opacity(0.45)
                    } else {
                        pal.hairline
                    })
                    .text_size(px(10.0))
                    .font_weight(if all_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if all_active { pal.jade_ok } else { pal.ink_muted })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.io.export_schema_filter = None;
                        cx.notify();
                    }))
                    .child("全部"),
            );
            for (s_i, sc) in self.snapshot.schemas.iter().take(6).enumerate() {
                let key = (sc.catalog.clone(), sc.name.clone());
                let active = schema_filter.as_ref() == Some(&key);
                let disp = sc.display_name();
                schema_pills = schema_pills.child(
                    div()
                        .id(SharedString::from(format!("exp-sc-f-{}", s_i)))
                        .cursor_pointer()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(5.5))
                        .bg(if active {
                            pal.jade_soft
                        } else {
                            pal.surface_subtle
                        })
                        .border_1()
                        .border_color(if active {
                            pal.jade_ok.opacity(0.45)
                        } else {
                            pal.hairline
                        })
                        .text_size(px(10.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.io.export_schema_filter = Some(key.clone());
                            cx.notify();
                        }))
                        .child(disp),
                );
            }
        }

        let refs_all = filtered_refs.clone();
        let refs_inv = filtered_refs;

        let list_el = if visible_cnt == 0 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(vec_icon(IconName::Search, 18.0, pal.ink_faint))
                .child(
                    div()
                        .text_size(ts.caption)
                        .text_color(pal.ink_muted)
                        .child("未找到匹配的数据表"),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    uniform_list(
                        "export-studio-table-queue",
                        visible_cnt,
                        cx.processor(move |_this, range: Range<usize>, _win, cx| {
                            let mut out = Vec::with_capacity(range.len());
                            for idx in range {
                                let card = &cards_arc[idx];
                                let is_active = active_owned.as_ref() == Some(&card.table_ref);
                                let is_checked = selected_set.contains(&card.table_ref);
                                let has_custom_cols = custom_plan_tables.contains(&card.table_ref);
                                let tbl_inspect = card.table_ref.clone();
                                let tbl_chk = card.table_ref.clone();
                                let schema_tag = if card.table_ref.is_external {
                                    card.table_ref.catalog.clone()
                                } else if card.table_ref.schema == "main" {
                                    "默认".to_string()
                                } else {
                                    card.table_ref.schema.clone()
                                };

                                out.push(
                                    div()
                                        .px(px(8.0))
                                        .py(px(2.5))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("exp-q-row-{}", idx)))
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(8.0))
                                                .rounded(px(9.0))
                                                .bg(if is_active {
                                                    pal.jade_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .border_1()
                                                .border_color(if is_active {
                                                    pal.jade_ok.opacity(0.45)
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.commit_export_col_alias(cx);
                                                    this.inspect_export_table(
                                                        tbl_inspect.clone(),
                                                        cx,
                                                    );
                                                }))
                                                .flex()
                                                .items_start()
                                                .gap(px(8.0))
                                                // 勾选框
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "exp-q-chk-{}",
                                                            idx
                                                        )))
                                                        .pt(px(2.0))
                                                        .flex_shrink_0()
                                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                            cx.stop_propagation()
                                                        })
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            if this
                                                                .io
                                                                .folio_export_selected
                                                                .contains(&tbl_chk)
                                                            {
                                                                this.io
                                                                    .folio_export_selected
                                                                    .remove(&tbl_chk);
                                                            } else {
                                                                this.io
                                                                    .folio_export_selected
                                                                    .insert(tbl_chk.clone());
                                                            }
                                                            if this.io.folio_export_selected.len()
                                                                != 1
                                                            {
                                                                this.io.export_split_column = None;
                                                            }
                                                            cx.notify();
                                                        }))
                                                        .child(
                                                            div()
                                                                .size(px(15.0))
                                                                .rounded(px(4.5))
                                                                .bg(if is_checked {
                                                                    pal.jade_ok
                                                                } else {
                                                                    pal.surface
                                                                })
                                                                .border_1()
                                                                .border_color(if is_checked {
                                                                    pal.jade_ok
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
                                                                        pal.jade_fg,
                                                                    ))
                                                                }),
                                                        ),
                                                )
                                                // 表名与元数据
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
                                                                        .child(
                                                                            card.table_ref
                                                                                .name
                                                                                .clone(),
                                                                        ),
                                                                )
                                                                .when(card.has_secret_columns, |d| {
                                                                    d.child(vec_icon(
                                                                        IconName::LockKeyhole,
                                                                        10.5,
                                                                        pal.cinnabar_danger,
                                                                    ))
                                                                })
                                                                .when(has_custom_cols, |d| {
                                                                    d.child(vec_icon(
                                                                        IconName::SlidersHorizontal,
                                                                        10.5,
                                                                        pal.pulse,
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
                                                                        .child(schema_tag),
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
                                                                            "{} · {}列",
                                                                            format_cn_rows(
                                                                                card.row_count
                                                                            ),
                                                                            card.column_count
                                                                        )),
                                                                ),
                                                        ),
                                                ),
                                        )
                                        .into_any_element(),
                                );
                            }
                            out
                        }),
                    )
                    .size_full()
                    .track_scroll(&self.io.folio_export_list_scroll_handle),
                )
                .child(
                    Scrollbar::vertical(&self.io.folio_export_list_scroll_handle)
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
                        "exp-queue-search",
                        &self.io.folio_export_search_input,
                        pal.jade_ok,
                        match_badge,
                        pal,
                        ts,
                        cx,
                    ))
                    .when(show_schema_bar, |d| d.child(schema_pills))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(2.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_muted)
                                    .child(format!("待导出清单 ({})", visible_cnt)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("exp-q-sel-all")
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(pal.jade_ok)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                for t in &refs_all {
                                                    this.io.folio_export_selected.insert(t.clone());
                                                }
                                                if this.io.folio_export_selected.len() != 1 {
                                                    this.io.export_split_column = None;
                                                }
                                                cx.notify();
                                            }))
                                            .child("全选"),
                                    )
                                    .child(
                                        div()
                                            .id("exp-q-sel-inv")
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_muted)
                                            .hover(|s| s.text_color(pal.ink_primary))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                for t in &refs_inv {
                                                    if this.io.folio_export_selected.contains(t) {
                                                        this.io.folio_export_selected.remove(t);
                                                    } else {
                                                        this.io
                                                            .folio_export_selected
                                                            .insert(t.clone());
                                                    }
                                                }
                                                if this.io.folio_export_selected.len() != 1 {
                                                    this.io.export_split_column = None;
                                                }
                                                cx.notify();
                                            }))
                                            .child("反选"),
                                    )
                                    .child(
                                        div()
                                            .id("exp-q-sel-clr")
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_muted)
                                            .hover(|s| s.text_color(pal.ink_primary))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.io.folio_export_selected.clear();
                                                this.io.export_split_column = None;
                                                cx.notify();
                                            }))
                                            .child("清空"),
                                    ),
                            ),
                    ),
            )
            .child(list_el)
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
                    .child(format!("已勾选 {} / {} 张表", sel_cnt, total_cnt))
                    .child(format_cn_rows(sel_rows)),
            )
    }

    /// Zone 2：中栏三页签交互画布容器
    fn render_export_center_stage(
        &self,
        active_card: Option<&FolioTableCard>,
        selected_cards: &[&FolioTableCard],
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_tab = self.io.export_center_tab;
        let page = self.io.export_inspect_page.as_ref();
        let drop_secret = self.io.export_options.drop_secret_columns;

        let col_badge = active_card.and_then(|c| {
            let p = page?;
            let plans = self
                .io
                .export_table_column_plans
                .get(&c.table_ref)
                .map(Vec::as_slice);
            let kept = p
                .columns
                .iter()
                .filter(|col| export_col_included(col, resolved_export_plan(plans, col), drop_secret))
                .count();
            Some(format!("{}/{}", kept, p.columns.len()))
        });

        let has_excel_warn = self.io.folio_export_format == ExportFormat::Xlsx
            && selected_cards.iter().any(|c| {
                let eff = self
                    .io
                    .export_options
                    .row_limit
                    .map(|l| c.row_count.min(l))
                    .unwrap_or(c.row_count);
                eff > 1_048_575
            });
        let has_sec_warn = selected_cards.iter().any(|c| c.has_secret_columns)
            && !self.io.export_mask_secret
            && !drop_secret;
        let warn_cnt = usize::from(has_excel_warn) + usize::from(has_sec_warn);

        let plan_badge = if warn_cnt > 0 {
            Some((format!("{} 项提醒", warn_cnt), pal.amber_warn))
        } else if self
            .snapshot
            .last_export_receipt
            .as_ref()
            .is_some_and(|r| r.path.exists())
        {
            Some(("有回执".to_string(), pal.jade_ok))
        } else {
            None
        };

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
                    .child(self.render_export_tab_btn(
                        "exp-tab-preview",
                        "实时预演",
                        IconName::Eye,
                        None,
                        ExportCenterTab::Preview,
                        active_tab,
                        pal.jade_ok,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(self.render_export_tab_btn(
                        "exp-tab-columns",
                        "字段与脱敏",
                        IconName::Columns3,
                        col_badge.map(|s| (s, pal.pulse)),
                        ExportCenterTab::Columns,
                        active_tab,
                        pal.pulse,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(self.render_export_tab_btn(
                        "exp-tab-plan",
                        "交付蓝图与回执",
                        IconName::FileSpreadsheet,
                        plan_badge,
                        ExportCenterTab::DeliveryPlan,
                        active_tab,
                        if warn_cnt > 0 { pal.amber_warn } else { pal.jade_ok },
                        pal,
                        ts,
                        cx,
                    )),
            )
            .when_some(active_card, |d, c| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .max_w(px(260.0))
                        .overflow_hidden()
                        .child(vec_icon(IconName::Table2, 12.0, pal.jade_ok))
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .child(c.table_ref.name.clone()),
                        ),
                )
            });

        let body = match active_tab {
            ExportCenterTab::DeliveryPlan => {
                self.render_export_delivery_plan_tab(selected_cards, pal, ts, cx)
            }
            ExportCenterTab::Columns => {
                if let Some(card) = active_card {
                    self.render_export_columns_tab(card, page, pal, ts, cx)
                } else {
                    div().flex_1()
                }
            }
            ExportCenterTab::Preview => {
                if let Some(card) = active_card {
                    self.render_export_preview_tab(card, page, pal, ts, cx)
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
    fn render_export_tab_btn(
        &self,
        id: &'static str,
        label: &'static str,
        icon: IconName,
        badge: Option<(String, Hsla)>,
        target: ExportCenterTab,
        active_tab: ExportCenterTab,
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
            .when(active, |d| d.border_1().border_color(tint.opacity(0.42)))
            .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
            .flex()
            .items_center()
            .gap(px(5.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.commit_export_col_alias(cx);
                this.io.export_center_tab = target;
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
            .when_some(badge, |d, (b_lbl, b_tint)| {
                d.child(
                    div()
                        .px(px(5.5))
                        .py(px(0.5))
                        .rounded_full()
                        .bg(b_tint.opacity(if pal.is_dark { 0.22 } else { 0.13 }))
                        .font_features(tabular_nums())
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(b_tint)
                        .child(b_lbl),
                )
            })
    }

    /// Zone 3：300px 右栏 — 独立滚动的交付策略、格式编解码器、智能拆分与隐私护栏检查器
    fn render_export_right_inspector(
        &self,
        selected_cards: &[&FolioTableCard],
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let cur_fmt = self.io.folio_export_format;
        let sel_cnt = selected_cards.len();
        let mask_on = self.io.export_mask_secret;
        let drop_sec = self.io.export_options.drop_secret_columns;
        let row_limit = self.io.export_options.row_limit;

        let mut cards = div()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0));

        // 卡片 1：一键场景预设（2×2 精工快选）
        let preset_card = Self::inspector_card("一键场景预设", IconName::Sparkles, pal.jade_ok, pal, ts)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(self.render_preset_tile(
                                "exp-pre-gov",
                                "政企脱敏",
                                "XLSX · 柔化",
                                ExportStudioPreset::GovMaskedXlsx,
                                pal.jade_ok,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_preset_tile(
                                "exp-pre-pq",
                                "分析归档",
                                "Parquet ZSTD",
                                ExportStudioPreset::AnalyticsParquet,
                                pal.pulse,
                                pal,
                                ts,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(self.render_preset_tile(
                                "exp-pre-gb",
                                "财务兼容",
                                "CSV GB18030",
                                ExportStudioPreset::LegacyGb18030Csv,
                                pal.accent,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_preset_tile(
                                "exp-pre-jsonl",
                                "安全流式",
                                "JSONL · 剔密",
                                ExportStudioPreset::StreamingJsonlSafe,
                                pal.amber_warn,
                                pal,
                                ts,
                                cx,
                            )),
                    ),
            );
        cards = cards.child(preset_card);

        // 卡片 2：输出格式与动态编解码器参数
        let mut fmt_grid = div().flex().flex_col().gap(px(6.0));
        for pair in [
            [ExportFormat::Xlsx, ExportFormat::Csv],
            [ExportFormat::Parquet, ExportFormat::Json],
        ] {
            let mut row = div().flex().gap(px(6.0));
            for fmt in pair {
                let active = cur_fmt == fmt;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("exp-fmt-{}", fmt.extension())))
                        .cursor_pointer()
                        .flex_1()
                        .h(px(34.0))
                        .px(px(9.0))
                        .rounded(px(8.0))
                        .bg(if active {
                            pal.jade_soft
                        } else {
                            pal.surface_subtle
                        })
                        .border_1()
                        .border_color(if active {
                            pal.jade_ok.opacity(0.6)
                        } else {
                            pal.hairline
                        })
                        .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
                        .flex()
                        .items_center()
                        .justify_between()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.io.folio_export_format = fmt;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .child(vec_icon(
                                    Self::export_format_icon(fmt),
                                    13.0,
                                    if active { pal.jade_ok } else { pal.ink_muted },
                                ))
                                .child(
                                    div()
                                        .text_size(ts.caption)
                                        .font_weight(if active {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if active {
                                            pal.ink_primary
                                        } else {
                                            pal.ink_secondary
                                        })
                                        .child(fmt.short_name()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(if active { pal.jade_ok } else { pal.ink_faint })
                                .child(format!(".{}", fmt.extension())),
                        ),
                );
            }
            fmt_grid = fmt_grid.child(row);
        }

        let mut format_card =
            Self::inspector_card("导出格式与编解码", IconName::Save, pal.jade_ok, pal, ts)
                .child(fmt_grid);

        // 动态格式专属参数区（只呈现当前格式最关键的专业控制项！）
        match cur_fmt {
            ExportFormat::Xlsx => {
                if sel_cnt >= 2 {
                    let per_file = self.io.folio_export_excel_per_file;
                    format_card = format_card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("多表组织方式"),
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
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .id("exp-xl-wb")
                                            .cursor_pointer()
                                            .flex_1()
                                            .h(px(25.0))
                                            .rounded(px(6.0))
                                            .bg(if !per_file {
                                                pal.surface_elevated
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(ts.micro)
                                            .font_weight(if !per_file {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if !per_file {
                                                pal.jade_ok
                                            } else {
                                                pal.ink_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.io.folio_export_excel_per_file = false;
                                                cx.notify();
                                            }))
                                            .child("多 Sheet 工作簿"),
                                    )
                                    .child(
                                        div()
                                            .id("exp-xl-files")
                                            .cursor_pointer()
                                            .flex_1()
                                            .h(px(25.0))
                                            .rounded(px(6.0))
                                            .bg(if per_file {
                                                pal.surface_elevated
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(ts.micro)
                                            .font_weight(if per_file {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if per_file {
                                                pal.jade_ok
                                            } else {
                                                pal.ink_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.io.folio_export_excel_per_file = true;
                                                cx.notify();
                                            }))
                                            .child("每表独立文件"),
                                    ),
                            ),
                    );
                }
            }
            ExportFormat::Csv => {
                let cur_enc = self.io.export_options.csv_encoding;
                let cur_del = self.io.export_options.csv_delimiter;
                let mut enc_seg = div()
                    .w_full()
                    .p(px(2.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .gap(px(2.0));
                for (i, enc) in ExportCsvEncoding::ALL.iter().copied().enumerate() {
                    let active = cur_enc == enc;
                    enc_seg = enc_seg.child(
                        div()
                            .id(SharedString::from(format!("exp-csv-enc-{}", i)))
                            .cursor_pointer()
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                pal.surface_elevated
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.io.export_options.csv_encoding = enc;
                                this.io.export_options.csv_utf8_bom =
                                    enc == ExportCsvEncoding::Utf8Bom;
                                cx.notify();
                            }))
                            .child(enc.label_cn()),
                    );
                }

                let mut del_seg = div()
                    .w_full()
                    .p(px(2.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .gap(px(2.0));
                for (i, del) in ExportCsvDelimiter::ALL.iter().copied().enumerate() {
                    let active = cur_del == del;
                    del_seg = del_seg.child(
                        div()
                            .id(SharedString::from(format!("exp-csv-del-{}", i)))
                            .cursor_pointer()
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                pal.surface_elevated
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.io.export_options.csv_delimiter = del;
                                cx.notify();
                            }))
                            .child(del.label_cn()),
                    );
                }

                format_card = format_card
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("字符编码（支持老版财务 GB18030）"),
                            )
                            .child(enc_seg),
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
                                    .child("列分隔符"),
                            )
                            .child(del_seg),
                    );
            }
            ExportFormat::Parquet => {
                let cur_comp = self.io.export_options.parquet_compression;
                let mut comp_seg = div()
                    .w_full()
                    .p(px(2.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .gap(px(2.0));
                for (i, comp) in ExportParquetCompression::ALL.iter().copied().enumerate() {
                    let active = cur_comp == comp;
                    comp_seg = comp_seg.child(
                        div()
                            .id(SharedString::from(format!("exp-pq-c-{}", i)))
                            .cursor_pointer()
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                pal.surface_elevated
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.io.export_options.parquet_compression = comp;
                                cx.notify();
                            }))
                            .child(comp.label_cn()),
                    );
                }
                format_card = format_card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("列存压缩算法"),
                        )
                        .child(comp_seg),
                );
            }
            ExportFormat::Json => {
                let cur_st = self.io.export_options.json_style;
                let mut st_seg = div()
                    .w_full()
                    .p(px(2.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .gap(px(2.0));
                for (i, st) in ExportJsonStyle::ALL.iter().copied().enumerate() {
                    let active = cur_st == st;
                    st_seg = st_seg.child(
                        div()
                            .id(SharedString::from(format!("exp-js-s-{}", i)))
                            .cursor_pointer()
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                pal.surface_elevated
                            } else {
                                Hsla::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.micro)
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.io.export_options.json_style = st;
                                cx.notify();
                            }))
                            .child(st.label_cn()),
                    );
                }
                format_card = format_card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("JSON 组织结构"),
                        )
                        .child(st_seg),
                );
            }
        }
        cards = cards.child(format_card);

        // 卡片 3：按列智能拆分（单表选中时可用，带快速搜索！）
        if sel_cnt == 1
            && let Some(ref page) = self.io.export_inspect_page
        {
            let sp_q = self
                .io
                .export_split_search_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            let active_split = self.io.export_split_column.clone();
            let split_per_file = self.io.export_split_per_file;

            let mut pills = div().flex().flex_wrap().gap(px(4.5));
            let none_active = active_split.is_none();
            pills = pills.child(
                div()
                    .id("exp-sp-none")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(if none_active {
                        pal.jade_soft
                    } else {
                        pal.surface_subtle
                    })
                    .border_1()
                    .border_color(if none_active {
                        pal.jade_ok.opacity(0.5)
                    } else {
                        pal.hairline
                    })
                    .text_size(px(10.5))
                    .font_weight(if none_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if none_active { pal.jade_ok } else { pal.ink_muted })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.io.export_split_column = None;
                        cx.notify();
                    }))
                    .child("不拆分"),
            );
            for (c_i, col) in page.columns.iter().enumerate() {
                if !sp_q.is_empty() && !matches_pinyin_text(&col.name, &sp_q) {
                    continue;
                }
                let active = active_split.as_deref() == Some(col.name.as_str());
                let col_nm = col.name.clone();
                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("exp-sp-col-{}", c_i)))
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(if active {
                            pal.pulse_soft
                        } else {
                            pal.surface_subtle
                        })
                        .border_1()
                        .border_color(if active {
                            pal.pulse_border
                        } else {
                            pal.hairline
                        })
                        .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
                        .text_size(px(10.5))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { pal.pulse } else { pal.ink_secondary })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.io.export_split_column = Some(col_nm.clone());
                            cx.notify();
                        }))
                        .child(col.name.clone()),
                );
            }

            let mut split_card =
                Self::inspector_card("按维度列智能拆分", IconName::LayoutGrid, pal.pulse, pal, ts)
                    .when(page.columns.len() > 8, |d| {
                        d.child(render_precision_search_box(
                            "exp-split-col-search",
                            &self.io.export_split_search_input,
                            pal.pulse,
                            None,
                            pal,
                            ts,
                            cx,
                        ))
                    })
                    .child(
                        div()
                            .id("exp-split-pills-scroll")
                            .max_h(px(104.0))
                            .overflow_y_scrollbar()
                            .child(pills),
                    );

            if active_split.is_some() {
                split_card = split_card.child(
                    div()
                        .w_full()
                        .p(px(2.5))
                        .rounded(px(8.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.hairline)
                        .flex()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id("exp-spm-wb")
                                .cursor_pointer()
                                .flex_1()
                                .h(px(25.0))
                                .rounded(px(6.0))
                                .bg(if !split_per_file {
                                    pal.pulse
                                } else {
                                    Hsla::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(ts.micro)
                                .font_weight(if !split_per_file {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if !split_per_file {
                                    pal.on_vivid()
                                } else {
                                    pal.ink_muted
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.io.export_split_per_file = false;
                                    cx.notify();
                                }))
                                .child("多 Sheet 工作簿"),
                        )
                        .child(
                            div()
                                .id("exp-spm-dir")
                                .cursor_pointer()
                                .flex_1()
                                .h(px(25.0))
                                .rounded(px(6.0))
                                .bg(if split_per_file {
                                    pal.pulse
                                } else {
                                    Hsla::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(ts.micro)
                                .font_weight(if split_per_file {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if split_per_file {
                                    pal.on_vivid()
                                } else {
                                    pal.ink_muted
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.io.export_split_per_file = true;
                                    cx.notify();
                                }))
                                .child("每组独立文件"),
                        ),
                );
            }
            cards = cards.child(split_card);
        }

        // 卡片 4：导出范围与涉密隐私护栏
        let mut scope_seg = div()
            .w_full()
            .p(px(2.5))
            .rounded(px(8.0))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .gap(px(2.0));
        for (i, (lim_opt, lbl)) in [
            (None, "全量"),
            (Some(10_000u64), "前1万"),
            (Some(100_000u64), "前10万"),
            (Some(500_000u64), "前50万"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = row_limit == lim_opt;
            scope_seg = scope_seg.child(
                div()
                    .id(SharedString::from(format!("exp-lim-{}", i)))
                    .cursor_pointer()
                    .flex_1()
                    .h(px(24.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        pal.surface_elevated
                    } else {
                        Hsla::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { pal.jade_ok } else { pal.ink_muted })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.io.export_options.row_limit = lim_opt;
                        cx.notify();
                    }))
                    .child(lbl),
            );
        }

        let privacy_card = Self::inspector_card(
            "导出范围与隐私护栏",
            IconName::ShieldCheck,
            pal.amber_warn,
            pal,
            ts,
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
                        .child("单表导出行数上限"),
                )
                .child(scope_seg),
        )
        .child(
            div()
                .id("exp-toggle-mask")
                .cursor_pointer()
                .px(px(8.5))
                .py(px(7.0))
                .rounded(px(7.5))
                .bg(if mask_on {
                    pal.amber_soft
                } else {
                    pal.surface_subtle
                })
                .border_1()
                .border_color(if mask_on {
                    pal.amber_warn.opacity(0.42)
                } else {
                    pal.hairline
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.io.export_mask_secret = !this.io.export_mask_secret;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child("涉密列柔化脱敏"),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(pal.ink_muted)
                                .child("姓名/证件/卡号外发自动打码"),
                        ),
                )
                .child(Self::render_micro_switch(mask_on, pal.amber_warn, pal)),
        )
        .child(
            div()
                .id("exp-toggle-drop-sec")
                .cursor_pointer()
                .px(px(8.5))
                .py(px(7.0))
                .rounded(px(7.5))
                .bg(if drop_sec {
                    pal.cinnabar_soft
                } else {
                    pal.surface_subtle
                })
                .border_1()
                .border_color(if drop_sec {
                    pal.cinnabar_danger.opacity(0.42)
                } else {
                    pal.hairline
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.io.export_options.drop_secret_columns =
                        !this.io.export_options.drop_secret_columns;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child("物理剔除全部涉密列"),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(pal.ink_muted)
                                .child("从导出表头与数据中彻底移除"),
                        ),
                )
                .child(Self::render_micro_switch(
                    drop_sec,
                    pal.cinnabar_danger,
                    pal,
                )),
        );
        cards = cards.child(privacy_card);

        // 卡片 5：上次导出快捷回执卡（有产物时即时直达定位/打开）
        if let Some(ref receipt) = self.snapshot.last_export_receipt
            && receipt.path.exists()
        {
            let fname = receipt
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("导出产物")
                .to_string();
            let p_rev = receipt.path.clone();
            let p_open = receipt.path.clone();
            let receipt_card = Self::inspector_card(
                "最近导出回执",
                IconName::CircleCheck,
                pal.jade_ok,
                pal,
                ts,
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(fname),
                    )
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .text_size(px(10.0))
                            .text_color(pal.jade_ok)
                            .child(format!(
                                "{} · {} · {} ms",
                                receipt.format.short_name(),
                                format_cn_rows(receipt.row_count),
                                receipt.elapsed_ms
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("exp-insp-rcpt-rev")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(26.0))
                            .rounded(px(6.5))
                            .bg(pal.jade_soft)
                            .border_1()
                            .border_color(pal.jade_ok.opacity(0.4))
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.jade_ok)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reveal_exported_path(&p_rev, cx);
                            }))
                            .child(vec_icon(IconName::FolderOpen, 11.0, pal.jade_ok))
                            .child("定位"),
                    )
                    .child(
                        div()
                            .id("exp-insp-rcpt-open")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(26.0))
                            .rounded(px(6.5))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .text_size(px(10.5))
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_exported_path(&p_open, cx);
                            }))
                            .child(vec_icon(IconName::ArrowUpRight, 11.0, pal.ink_secondary))
                            .child("打开"),
                    ),
            );
            cards = cards.child(receipt_card);
        }

        div()
            .w(px(300.0))
            .flex_shrink_0()
            .h_full()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("exp-right-inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(cards),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_preset_tile(
        &self,
        id: &'static str,
        title: &'static str,
        sub: &'static str,
        preset: ExportStudioPreset,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .px(px(9.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.hairline)
            .hover(|s| s.bg(pal.surface_hover).border_color(tint.opacity(0.45)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.apply_export_preset(preset, cx);
            }))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(tint)
                    .child(sub),
            )
    }
}
