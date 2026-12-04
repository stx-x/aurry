use std::ops::Range;
use std::sync::Arc;

use aurry_proto::{
    ExportFormat, FolioTableCard, SensitivityLevel, SheetPage, SpatialStage, TableRef,
    WorkbenchAction,
};
use aurry_storage::cn_format::{
    format_cn_rows, format_cn_table_rows, matches_pinyin_text, soften_secret_preview,
    visual_char_width,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::ROW_NUM_GUTTER_WIDTH;
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 对偶批量导出工作台极简顶栏（与批量导入顶栏严格对称：翡翠绿主色 + 返回药丸 / 库名 / 批量导出 + 确认导出主药丸）
    pub(crate) fn render_export_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();
        let selected_tables: Vec<TableRef> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .map(|c| c.table_ref.clone())
            .collect();
        let sel_cnt = selected_tables.len();
        let total_selected_rows: u64 = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .map(|c| c.row_count)
            .sum();

        let cur_fmt = self.io.folio_export_format;
        let excel_per_file = self.io.folio_export_excel_per_file;
        let is_workbook = sel_cnt >= 2 && cur_fmt == ExportFormat::Xlsx && !excel_per_file;
        let active_split_col = if sel_cnt == 1 {
            self.io.export_split_column.clone().filter(|col| {
                self.io
                    .export_inspect_page
                    .as_ref()
                    .is_some_and(|p| p.columns.iter().any(|c| c.name == *col))
            })
        } else {
            None
        };
        let split_per_file = self.io.export_split_per_file;
        let last_export_path = self
            .snapshot
            .last_export_receipt
            .as_ref()
            .map(|r| r.path.clone())
            .filter(|p| p.exists());

        let commit_label = if sel_cnt == 0 {
            "请选择表".to_string()
        } else if let Some(ref sc) = active_split_col {
            if split_per_file {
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

        let meta_text = format!(
            "已选 {} / {} 张表 · 共 {}",
            sel_cnt,
            total_tables,
            format_cn_rows(total_selected_rows)
        );
        let db_stem = db_title.clone();

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            // 左段：与批量导入完全一致的面包屑排布
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(8.5))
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
                            .hover(|s| s.border_color(pal.jade_ok.opacity(0.6)).bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .tooltip(|window, cx| Tooltip::new("返回全部数据表 (ESC)").build(window, cx))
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
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(170.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child(db_title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(vec_icon(IconName::ArrowUpFromLine, 13.0, pal.jade_ok))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("批量导出"),
                            )
                            .child(
                                div()
                                    .pl(px(3.0))
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(meta_text),
                            ),
                    ),
            )
            // 右段：主翡翠绿确认导出药丸 + 隔离竖线 + 偏好药丸
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .when_some(last_export_path, |el, rec_path| {
                        let reveal_label = if cfg!(target_os = "macos") {
                            "在访达中显示"
                        } else {
                            "打开导出位置"
                        };
                        el.child(
                            div()
                                .id("exp-reveal-last-btn")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(11.0))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border_strong)
                                .hover(|s| {
                                    s.border_color(pal.jade_ok.opacity(0.65))
                                        .bg(pal.surface_hover)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reveal_exported_path(&rec_path, cx);
                                }))
                                .child(vec_icon(IconName::FolderOpen, 12.5, pal.jade_ok))
                                .child(reveal_label),
                        )
                    })
                    .when(sel_cnt > 0, |el| {
                        let split_col_for_click = active_split_col.clone();
                        el.child(
                            div()
                                .id("exp-commit-all-btn")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(15.0))
                                .rounded_full()
                                .bg(pal.jade_ok)
                                .shadow(pal.hud_glow_shadow(false))
                                .hover(|s| s.opacity(0.9))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.jade_fg)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    if selected_tables.is_empty() {
                                        return;
                                    }
                                    let mask = this.io.export_mask_secret;
                                    let fmt = this.io.folio_export_format;
                                    if selected_tables.len() == 1 {
                                        let tbl = &selected_tables[0];
                                        let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
                                        if let Some(ref split_col) = split_col_for_click {
                                            let mode = if this.io.export_split_per_file {
                                                aurry_proto::SplitExportMode::PerGroupFiles
                                            } else {
                                                aurry_proto::SplitExportMode::MultiSheetWorkbook
                                            };
                                            this.pick_and_export_split_by_column(
                                                sql,
                                                tbl.name.clone(),
                                                split_col.clone(),
                                                mode,
                                                fmt,
                                                mask,
                                                win,
                                                cx,
                                            );
                                        } else {
                                            this.pick_and_export_query(
                                                sql,
                                                tbl.name.clone(),
                                                fmt,
                                                mask,
                                                win,
                                                cx,
                                            );
                                        }
                                    } else if fmt == ExportFormat::Xlsx
                                        && !this.io.folio_export_excel_per_file
                                    {
                                        this.pick_and_export_tables_workbook(
                                            selected_tables.clone(),
                                            db_stem.clone(),
                                            mask,
                                            win,
                                            cx,
                                        );
                                    } else {
                                        this.pick_and_export_tables_to_directory(
                                            selected_tables.clone(),
                                            fmt,
                                            mask,
                                            win,
                                            cx,
                                        );
                                    }
                                }))
                                .child(vec_icon(IconName::ArrowUpFromLine, 13.0, pal.jade_fg))
                                .child(commit_label),
                        )
                    })
                    .child(div().w(px(1.0)).h(px(14.0)).bg(pal.border))
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    /// 旗舰对偶双悬浮卡片批量导出空间（左：百表虚拟清单 + 导出策略蓝图 | 右：实时数据预览与所见即所导脱敏网格）
    pub(crate) fn render_export_staging_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.snapshot.folio_cards.is_empty() {
            return div()
                .size_full()
                .bg(pal.canvas)
                .flex()
                .items_center()
                .justify_center()
                .text_color(pal.ink_muted)
                .child("当前工作台没有可导出的数据表")
                .into_any_element();
        }

        let active_card = self
            .io.export_inspected_table
            .as_ref()
            .and_then(|t| self.snapshot.folio_cards.iter().find(|c| &c.table_ref == t))
            .or_else(|| self.snapshot.folio_cards.first())
            .cloned();

        let left_rail = self
            .render_export_master_rail(active_card.as_ref().map(|c| &c.table_ref), pal, ts, cx)
            .into_any_element();

        let right_pane: AnyElement = if let (Some(card), Some(page)) =
            (active_card, self.io.export_inspect_page.clone())
        {
            self.render_export_live_sheet_pane(&card, page, pal, ts, cx)
                .into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(vec_icon(IconName::Table2, 26.0, pal.ink_faint))
                .child(
                    div()
                        .text_size(ts.body)
                        .text_color(pal.ink_muted)
                        .child("点击左侧任意数据表即可实时预览导出内容与脱敏效果"),
                )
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

    /// 左侧「待导出清单（120 FPS 虚拟滚动支持千表）」与「导出策略蓝图」精密浮卡
    fn render_export_master_rail(
        &self,
        active_ref: Option<&TableRef>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_cards = &self.snapshot.folio_cards;
        let total_count = all_cards.len();
        let selected_count = all_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .count();

        let search_kw = self
            .io.folio_export_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        let filtered_cards: Arc<Vec<FolioTableCard>> = Arc::new(
            all_cards
                .iter()
                .filter(|c| match &self.io.export_schema_filter {
                    None => true,
                    Some((cat, sc)) => &c.table_ref.catalog == cat && &c.table_ref.schema == sc,
                })
                .filter(|c| {
                    search_kw.is_empty()
                        || matches_pinyin_text(&c.table_ref.name, &search_kw)
                        || matches_pinyin_text(&c.table_ref.schema, &search_kw)
                })
                .cloned()
                .collect(),
        );
        let filtered_cnt = filtered_cards.len();
        let visible_all_selected = filtered_cnt > 0
            && filtered_cards
                .iter()
                .all(|c| self.io.folio_export_selected.contains(&c.table_ref));
        let visible_refs: Vec<TableRef> =
            filtered_cards.iter().map(|c| c.table_ref.clone()).collect();

        let show_schema_pills = self.snapshot.schemas.len() > 1
            || self
                .snapshot
                .schemas
                .iter()
                .any(|s| s.name != "main" || s.is_external);

        let cur_fmt = self.io.folio_export_format;
        let excel_per_file = self.io.folio_export_excel_per_file;
        let mask_on = self.io.export_mask_secret;
        let active_ref_owned = active_ref.cloned();
        let cards_for_vlist = filtered_cards.clone();

        div()
            .w(px(336.0))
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
            // ── 顶部：待导出清单标题 + 数量胶囊 + 全选/清空 ─────────────────────
            .child(
                div()
                    .px(px(14.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(div().size(px(6.5)).rounded_full().bg(pal.jade_ok))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("待导出清单"),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.5))
                                            .py(px(1.5))
                                            .rounded_full()
                                            .bg(pal.jade_soft)
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.jade_ok)
                                            .child(format!("{}/{}", selected_count, total_count)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("exp-rail-toggle-all")
                                    .cursor_pointer()
                                    .px(px(8.5))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.jade_ok.opacity(0.6))
                                            .text_color(pal.ink_primary)
                                    })
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_muted)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if visible_all_selected {
                                            for r in &visible_refs {
                                                this.io.folio_export_selected.remove(r);
                                            }
                                        } else {
                                            for r in &visible_refs {
                                                this.io.folio_export_selected.insert(r.clone());
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child(if visible_all_selected {
                                        if search_kw.is_empty() && self.io.export_schema_filter.is_none()
                                        {
                                            "清空"
                                        } else {
                                            "取消可见"
                                        }
                                    } else if search_kw.is_empty()
                                        && self.io.export_schema_filter.is_none()
                                    {
                                        "全选"
                                    } else {
                                        "全选可见"
                                    }),
                            ),
                    )
                    // 精工毛玻璃搜索仪（百表/千表秒级过滤）
                    .child(render_precision_search_box(
                        "export-search",
                        &self.io.folio_export_search_input,
                        pal.jade_ok,
                        if search_kw.is_empty() {
                            None
                        } else {
                            Some(format!("{}/{}", filtered_cnt, total_count))
                        },
                        pal,
                        ts,
                        cx,
                    ))
                    // 分区过滤胶囊（多分区时展示）
                    .when(show_schema_pills, |el| {
                        let all_sc = self.io.export_schema_filter.is_none();
                        el.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.5))
                                .child(
                                    div()
                                        .id("exp-sc-all")
                                        .cursor_pointer()
                                        .px(px(7.5))
                                        .py(px(2.5))
                                        .rounded(px(5.5))
                                        .border_1()
                                        .when(all_sc, |d| {
                                            d.bg(pal.jade_soft)
                                                .border_color(pal.jade_ok.opacity(0.55))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.jade_ok)
                                        })
                                        .when(!all_sc, |d| {
                                            d.bg(pal.surface_subtle)
                                                .border_color(pal.hairline)
                                                .text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .text_size(px(10.0))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.io.export_schema_filter = None;
                                            this.io.folio_export_list_scroll_handle
                                                .scroll_to_item(0, ScrollStrategy::Top);
                                            cx.notify();
                                        }))
                                        .child("全部分区"),
                                )
                                .children(self.snapshot.schemas.iter().enumerate().map(
                                    |(si, sc)| {
                                        let key = (sc.catalog.clone(), sc.name.clone());
                                        let active =
                                            self.io.export_schema_filter.as_ref() == Some(&key);
                                        let label = sc.display_name();
                                        div()
                                            .id(("exp-sc-pill", si))
                                            .cursor_pointer()
                                            .max_w(px(110.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .px(px(7.5))
                                            .py(px(2.5))
                                            .rounded(px(5.5))
                                            .border_1()
                                            .when(active, |d| {
                                                d.bg(pal.jade_soft)
                                                    .border_color(pal.jade_ok.opacity(0.55))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.jade_ok)
                                            })
                                            .when(!active, |d| {
                                                d.bg(pal.surface_subtle)
                                                    .border_color(pal.hairline)
                                                    .text_color(pal.ink_muted)
                                                    .hover(|s| s.text_color(pal.ink_primary))
                                            })
                                            .text_size(px(10.0))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.io.export_schema_filter = Some(key.clone());
                                                this.io.folio_export_list_scroll_handle
                                                    .scroll_to_item(0, ScrollStrategy::Top);
                                                cx.notify();
                                            }))
                                            .child(format!("{} {}", label, sc.table_count))
                                    },
                                )),
                        )
                    }),
            )
            // ── 中段：120 FPS 虚拟化百表勾选与检视清单 ──────────────────────────
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .overflow_hidden()
                    .child(if filtered_cnt == 0 {
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .child(vec_icon(IconName::Search, 20.0, pal.ink_faint))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child("没有匹配筛选条件的数据表"),
                            )
                            .into_any_element()
                    } else {
                        uniform_list(
                            "exp-staging-vlist",
                            filtered_cnt,
                            cx.processor(move |this, range: Range<usize>, _win, cx| {
                                let cards = cards_for_vlist.clone();
                                let cur_active = active_ref_owned.clone();
                                range
                                    .map(|i| {
                                        let card = &cards[i];
                                        let tref_pick = card.table_ref.clone();
                                        let tref_toggle = card.table_ref.clone();
                                        let is_sel =
                                            this.io.folio_export_selected.contains(&card.table_ref);
                                        let is_active =
                                            cur_active.as_ref() == Some(&card.table_ref);
                                        let schema_tag = if card.table_ref.is_external {
                                            Some(card.table_ref.catalog.clone())
                                        } else if card.table_ref.schema != "main" {
                                            Some(card.table_ref.schema.clone())
                                        } else {
                                            None
                                        };
                                        let out_hint = if cur_fmt == ExportFormat::Xlsx
                                            && !excel_per_file
                                            && selected_count >= 2
                                        {
                                            format!(
                                                "工作表 · {}",
                                                card.table_ref
                                                    .name
                                                    .chars()
                                                    .take(18)
                                                    .collect::<String>()
                                            )
                                        } else {
                                            format!(
                                                "{}.{}",
                                                card.table_ref
                                                    .name
                                                    .chars()
                                                    .take(16)
                                                    .collect::<String>(),
                                                cur_fmt.extension()
                                            )
                                        };

                                        div()
                                            .w_full()
                                            .h(px(62.0))
                                            .px(px(10.0))
                                            .pr(px(16.0))
                                            .py(px(3.5))
                                            .child(
                                                div()
                                                    .id(("exp-rail-row", i))
                                                    .cursor_pointer()
                                                    .relative()
                                                    .size_full()
                                                    .pl(px(12.0))
                                                    .pr(px(10.0))
                                                    .py(px(8.0))
                                                    .rounded(px(10.0))
                                                    .border_1()
                                                    .when(is_active, |d| {
                                                        d.bg(pal.surface_elevated)
                                                            .border_color(pal.jade_ok.opacity(0.65))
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
                                                    .justify_between()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.inspect_export_table(
                                                            tref_pick.clone(),
                                                            cx,
                                                        );
                                                    }))
                                                    .when(is_active, |d| {
                                                        d.child(
                                                            div()
                                                                .absolute()
                                                                .left_0()
                                                                .top(px(8.0))
                                                                .bottom(px(8.0))
                                                                .w(px(3.0))
                                                                .rounded_full()
                                                                .bg(pal.jade_ok),
                                                        )
                                                    })
                                                    // 第一行：勾选圈 + 表名 + 分区徽标
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .id(("exp-rail-chk", i))
                                                                    .cursor_pointer()
                                                                    .size(px(16.0))
                                                                    .flex_shrink_0()
                                                                    .rounded_full()
                                                                    .border_1()
                                                                    .when(is_sel, |d| {
                                                                        d.bg(pal.jade_ok)
                                                                            .border_color(
                                                                                pal.jade_ok,
                                                                            )
                                                                    })
                                                                    .when(!is_sel, |d| {
                                                                        d.bg(pal.surface)
                                                                            .border_color(
                                                                                pal.border_strong,
                                                                            )
                                                                            .hover(|s| {
                                                                                s.border_color(
                                                                                    pal.jade_ok,
                                                                                )
                                                                            })
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .on_mouse_down(
                                                                        MouseButton::Left,
                                                                        |_, _, cx| {
                                                                            cx.stop_propagation()
                                                                        },
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            if this
                                                                                .io.folio_export_selected
                                                                                .contains(
                                                                                    &tref_toggle,
                                                                                )
                                                                            {
                                                                                this.io.folio_export_selected
                                                                                    .remove(
                                                                                        &tref_toggle,
                                                                                    );
                                                                            } else {
                                                                                this.io.folio_export_selected
                                                                                    .insert(
                                                                                        tref_toggle
                                                                                            .clone(),
                                                                                    );
                                                                            }
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .when(is_sel, |d| {
                                                                        d.child(vec_icon(
                                                                            IconName::Check,
                                                                            10.0,
                                                                            pal.jade_fg,
                                                                        ))
                                                                    }),
                                                            )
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
                                                                    .text_color(pal.ink_primary)
                                                                    .child(
                                                                        card.table_ref.name.clone(),
                                                                    ),
                                                            )
                                                            .when_some(schema_tag, |d, sc| {
                                                                d.child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .max_w(px(66.0))
                                                                        .overflow_hidden()
                                                                        .whitespace_nowrap()
                                                                        .text_ellipsis()
                                                                        .px(px(5.0))
                                                                        .py(px(1.0))
                                                                        .rounded(px(4.0))
                                                                        .bg(pal.surface)
                                                                        .border_1()
                                                                        .border_color(pal.hairline)
                                                                        .text_size(px(9.0))
                                                                        .text_color(pal.ink_faint)
                                                                        .child(sc),
                                                                )
                                                            }),
                                                    )
                                                    // 第二行：输出去向预览 + 涉密锁 + 行列体量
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
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(px(10.0))
                                                                    .text_color(pal.ink_muted)
                                                                    .child(out_hint),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(5.0))
                                                                    .when(
                                                                        card.has_secret_columns,
                                                                        |d| {
                                                                            d.child(vec_icon(
                                                                                IconName::LockKeyhole,
                                                                                10.0,
                                                                                pal.amber_warn,
                                                                            ))
                                                                        },
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .font_family(
                                                                                mono_font_family(),
                                                                            )
                                                                            .font_features(
                                                                                tabular_nums(),
                                                                            )
                                                                            .text_size(px(10.0))
                                                                            .text_color(
                                                                                pal.ink_faint,
                                                                            )
                                                                            .child(format!(
                                                                                "{} · {}列",
                                                                                format_cn_table_rows(
                                                                                    card.row_count,
                                                                                    card.table_ref.is_view
                                                                                )
                                                                                .replace(" 行", "行"),
                                                                                card.column_count
                                                                            )),
                                                                    ),
                                                            ),
                                                    ),
                                            )
                                            .into_any_element()
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.io.folio_export_list_scroll_handle)
                        .size_full()
                        .into_any_element()
                    })
                    .when(filtered_cnt > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(3.0))
                                .bottom(px(4.0))
                                .w(px(9.0))
                                .child(
                                    Scrollbar::vertical(&self.io.folio_export_list_scroll_handle)
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always)
                                        .max_fps(120),
                                ),
                        )
                    }),
            )
            // ── 底部：导出策略蓝图坞（对偶导入的「多表合并蓝图」） ───────────────
            .child(
                div()
                    .w_full()
                    .p(px(13.0))
                    .bg(pal.surface_elevated)
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    // 格式 4 枚精工切换器
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_muted)
                                    .child("导出格式"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .children(ExportFormat::ALL.into_iter().enumerate().map(
                                        |(i, fmt)| {
                                            let active = cur_fmt == fmt;
                                            let (tint, soft_bg) = match fmt {
                                                ExportFormat::Xlsx => (pal.jade_ok, pal.jade_soft),
                                                ExportFormat::Csv => (pal.accent, pal.accent_soft),
                                                ExportFormat::Parquet => {
                                                    (pal.pulse, pal.pulse_soft)
                                                }
                                                ExportFormat::Json => {
                                                    (pal.amber_warn, pal.amber_soft)
                                                }
                                            };
                                            div()
                                                .id(("exp-stage-fmt", i))
                                                .cursor_pointer()
                                                .flex_1()
                                                .h(px(28.0))
                                                .rounded(px(7.5))
                                                .border_1()
                                                .when(active, |d| {
                                                    d.bg(soft_bg)
                                                        .border_color(tint.opacity(0.65))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(tint)
                                                })
                                                .when(!active, |d| {
                                                    d.bg(pal.surface_subtle)
                                                        .border_color(pal.hairline)
                                                        .text_color(pal.ink_muted)
                                                        .hover(|s| {
                                                            s.bg(pal.surface_hover)
                                                                .text_color(pal.ink_primary)
                                                        })
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(11.0))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.io.folio_export_format = fmt;
                                                    cx.notify();
                                                }))
                                                .child(fmt.short_name())
                                        },
                                    )),
                            ),
                    )
                    // Excel 多表组织模式二选一
                    .when(selected_count >= 2 && cur_fmt == ExportFormat::Xlsx, |el| {
                        el.child(
                            div()
                                .w_full()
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
                                        .id("exp-stage-xlsx-wb")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(25.0))
                                        .rounded(px(6.0))
                                        .when(!excel_per_file, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.jade_ok.opacity(0.6))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.jade_ok)
                                        })
                                        .when(excel_per_file, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.io.folio_export_excel_per_file = false;
                                            cx.notify();
                                        }))
                                        .child("合并工作簿 (多Sheet)"),
                                )
                                .child(
                                    div()
                                        .id("exp-stage-xlsx-split")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(25.0))
                                        .rounded(px(6.0))
                                        .when(excel_per_file, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.jade_ok.opacity(0.6))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.jade_ok)
                                        })
                                        .when(!excel_per_file, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.io.folio_export_excel_per_file = true;
                                            cx.notify();
                                        }))
                                        .child("每表独立文件"),
                                ),
                        )
                    })
                    // 一键场景交付预设（政企脱敏 / 高速分析 / 通用 CSV）
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .children(
                                [
                                    ("政企脱敏", ExportFormat::Xlsx, true),
                                    ("分析归档", ExportFormat::Parquet, false),
                                    ("中文CSV", ExportFormat::Csv, false),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(pi, (lbl, pfmt, pmask))| {
                                    let active = cur_fmt == pfmt && mask_on == pmask;
                                    div()
                                        .id(("exp-preset-pill", pi))
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(23.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .when(active, |d| {
                                            d.bg(pal.jade_soft)
                                                .border_color(pal.jade_ok.opacity(0.6))
                                                .text_color(pal.jade_ok)
                                                .font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .when(!active, |d| {
                                            d.bg(pal.surface_subtle)
                                                .border_color(pal.hairline)
                                                .text_color(pal.ink_muted)
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .text_color(pal.ink_primary)
                                                })
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.io.folio_export_format = pfmt;
                                            this.io.export_mask_secret = pmask;
                                            cx.notify();
                                        }))
                                        .child(lbl)
                                }),
                            ),
                    )
                    // 单表按维度列自动拆分导出（多 Sheet 工作簿 / 每组独立文件）
                    .when(selected_count == 1, |el| {
                        let dim_cols: Vec<String> = self
                            .io
                            .export_inspect_page
                            .as_ref()
                            .map(|p| {
                                let mut non_num: Vec<String> = p
                                    .columns
                                    .iter()
                                    .filter(|c| {
                                        !c.is_numeric && c.sensitivity != SensitivityLevel::Secret
                                    })
                                    .map(|c| c.name.clone())
                                    .collect();
                                if non_num.len() < 5 {
                                    for c in &p.columns {
                                        if !non_num.contains(&c.name) {
                                            non_num.push(c.name.clone());
                                        }
                                        if non_num.len() >= 6 {
                                            break;
                                        }
                                    }
                                }
                                non_num.into_iter().take(6).collect()
                            })
                            .unwrap_or_default();
                        let active_split = self
                            .io
                            .export_split_column
                            .clone()
                            .filter(|s| dim_cols.contains(s));
                        let split_per_file = self.io.export_split_per_file;
                        el.when(!dim_cols.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.5))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_muted)
                                                    .child("按列拆分导出"),
                                            )
                                            .when_some(active_split.clone(), |h, col| {
                                                h.child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(pal.jade_ok)
                                                        .child(format!("按「{}」分组", col)),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(4.5))
                                            .child(
                                                div()
                                                    .id("exp-split-none")
                                                    .cursor_pointer()
                                                    .px(px(7.5))
                                                    .py(px(2.5))
                                                    .rounded(px(5.5))
                                                    .border_1()
                                                    .when(active_split.is_none(), |d| {
                                                        d.bg(pal.jade_soft)
                                                            .border_color(pal.jade_ok.opacity(0.6))
                                                            .text_color(pal.jade_ok)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(active_split.is_some(), |d| {
                                                        d.bg(pal.surface_subtle)
                                                            .border_color(pal.hairline)
                                                            .text_color(pal.ink_muted)
                                                    })
                                                    .text_size(px(10.0))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.io.export_split_column = None;
                                                        cx.notify();
                                                    }))
                                                    .child("不拆分"),
                                            )
                                            .children(dim_cols.into_iter().enumerate().map(
                                                |(ci, col)| {
                                                    let is_cur = active_split.as_deref()
                                                        == Some(col.as_str());
                                                    let col_click = col.clone();
                                                    div()
                                                        .id(("exp-split-col", ci))
                                                        .cursor_pointer()
                                                        .px(px(7.5))
                                                        .py(px(2.5))
                                                        .rounded(px(5.5))
                                                        .border_1()
                                                        .when(is_cur, |d| {
                                                            d.bg(pal.jade_soft)
                                                                .border_color(
                                                                    pal.jade_ok.opacity(0.65),
                                                                )
                                                                .text_color(pal.jade_ok)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                        })
                                                        .when(!is_cur, |d| {
                                                            d.bg(pal.surface_subtle)
                                                                .border_color(pal.hairline)
                                                                .text_color(pal.ink_muted)
                                                                .hover(|s| {
                                                                    s.bg(pal.surface_hover)
                                                                        .text_color(pal.ink_primary)
                                                                })
                                                        })
                                                        .text_size(px(10.0))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.io.export_split_column =
                                                                    Some(col_click.clone());
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(col)
                                                },
                                            )),
                                    )
                                    .when(active_split.is_some(), |m| {
                                        m.child(
                                            div()
                                                .w_full()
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
                                                        .id("exp-split-mode-wb")
                                                        .cursor_pointer()
                                                        .flex_1()
                                                        .h(px(24.0))
                                                        .rounded(px(6.0))
                                                        .when(!split_per_file, |d| {
                                                            d.bg(pal.surface)
                                                                .border_1()
                                                                .border_color(
                                                                    pal.jade_ok.opacity(0.6),
                                                                )
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.jade_ok)
                                                        })
                                                        .when(split_per_file, |d| {
                                                            d.text_color(pal.ink_muted)
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_size(px(10.0))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.io.export_split_per_file = false;
                                                            cx.notify();
                                                        }))
                                                        .child("多 Sheet 工作簿 (.xlsx)"),
                                                )
                                                .child(
                                                    div()
                                                        .id("exp-split-mode-files")
                                                        .cursor_pointer()
                                                        .flex_1()
                                                        .h(px(24.0))
                                                        .rounded(px(6.0))
                                                        .when(split_per_file, |d| {
                                                            d.bg(pal.surface)
                                                                .border_1()
                                                                .border_color(
                                                                    pal.jade_ok.opacity(0.6),
                                                                )
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.jade_ok)
                                                        })
                                                        .when(!split_per_file, |d| {
                                                            d.text_color(pal.ink_muted)
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_size(px(10.0))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.io.export_split_per_file = true;
                                                            cx.notify();
                                                        }))
                                                        .child("每组独立文件"),
                                                ),
                                        )
                                    }),
                            )
                        })
                    })
                    // 涉密列柔化脱敏开关（右侧表格实时可见脱敏效果！）
                    .child(
                        div()
                            .id("exp-stage-mask-toggle")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.5))
                            .bg(if mask_on {
                                pal.amber_soft
                            } else {
                                pal.surface_subtle
                            })
                            .border_1()
                            .border_color(if mask_on {
                                pal.amber_warn.opacity(0.55)
                            } else {
                                pal.hairline
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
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
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(vec_icon(
                                                IconName::ShieldCheck,
                                                12.0,
                                                if mask_on {
                                                    pal.amber_warn
                                                } else {
                                                    pal.ink_muted
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .text_size(ts.micro)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child("涉密列脱敏写出"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_muted)
                                            .child("右侧实时预览脱敏结果，原表不受影响"),
                                    ),
                            )
                            .child(Self::render_micro_switch(mask_on, pal.amber_warn, pal)),
                    ),
            )
    }

    /// 右侧实时导出数据表预演区（与导入右侧深看网格严格同构 + 边角无缝收口 + 实时脱敏所见即所导）
    fn render_export_live_sheet_pane(
        &self,
        card: &FolioTableCard,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mask_on = self.io.export_mask_secret;
        let cur_fmt = self.io.folio_export_format;
        let excel_per_file = self.io.folio_export_excel_per_file;
        let sel_cnt = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.io.folio_export_selected.contains(&c.table_ref))
            .count();
        let is_selected_for_export = self.io.folio_export_selected.contains(&card.table_ref);

        let cols = page.columns.clone();
        let rows = Arc::new(page.rows.clone());
        let preview_row_cnt = rows.len();

        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(ci, col)| {
                let mut w = visual_char_width(&col.name) + 6;
                for r in rows.iter().take(40) {
                    if let Some(Some(v)) = r.get(ci) {
                        w = w.max(visual_char_width(v).min(38));
                    }
                }
                ((w as f32) * 8.2 + 28.0).clamp(96.0, 290.0)
            })
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>().max(320.0);
        let sb_size = px(11.0);
        let rows_for_list = rows.clone();
        let cols_for_list = cols.clone();
        let widths_for_list = col_px_widths.clone();

        let secret_col_cnt = cols
            .iter()
            .filter(|c| c.sensitivity == SensitivityLevel::Secret)
            .count();
        let dest_summary = if sel_cnt == 0 {
            "请先在左侧勾选至少一张数据表".to_string()
        } else if sel_cnt == 1 {
            format!("将导出为单份 {} 文件", cur_fmt.short_name())
        } else if cur_fmt == ExportFormat::Xlsx && !excel_per_file {
            format!("合并为单份 Excel 工作簿（共 {} 个工作表）", sel_cnt)
        } else {
            format!(
                "分表输出至目标目录（共 {} 份独立 {} 文件）",
                sel_cnt,
                cur_fmt.short_name()
            )
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            // ── 顶部：当前预览表属性条（表名、分区、导出选中态、实时脱敏提示） ───
            .child(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(11.0))
                    .bg(pal.surface_elevated)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(
                                if card.table_ref.is_view {
                                    IconName::Eye
                                } else {
                                    IconName::Table2
                                },
                                14.5,
                                pal.jade_ok,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(card.table_ref.name.clone()),
                            )
                            .when(card.table_ref.schema != "main", |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.5))
                                        .py(px(1.5))
                                        .rounded(px(5.0))
                                        .bg(pal.surface_subtle)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_muted)
                                        .child(card.table_ref.schema.clone()),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child(format!(
                                        "{} · {} 列",
                                        format_cn_table_rows(card.row_count, card.table_ref.is_view),
                                        card.column_count
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(secret_col_cnt > 0, |el| {
                                el.child(
                                    div()
                                        .px(px(8.5))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(if mask_on {
                                            pal.amber_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .border_color(if mask_on {
                                            pal.amber_warn.opacity(0.55)
                                        } else {
                                            pal.border
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(4.5))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if mask_on {
                                            pal.amber_warn
                                        } else {
                                            pal.ink_muted
                                        })
                                        .child(vec_icon(
                                            IconName::LockKeyhole,
                                            10.5,
                                            pal.amber_warn,
                                        ))
                                        .child(if mask_on {
                                            format!("{} 个涉密列实时脱敏中", secret_col_cnt)
                                        } else {
                                            format!("含 {} 个涉密列（明文导出）", secret_col_cnt)
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(if is_selected_for_export {
                                        pal.jade_soft
                                    } else {
                                        pal.surface_subtle
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_selected_for_export {
                                        pal.jade_ok
                                    } else {
                                        pal.ink_faint
                                    })
                                    .child(if is_selected_for_export {
                                        "已纳入导出"
                                    } else {
                                        "未勾选"
                                    }),
                            ),
                    ),
            )
            // ── 中段：实时虚拟数据预演表（三边角精密收口） ───────────────────────
            .child(
                div()
                    .id("exp-inspect-grid-root")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                        let delta = ev.delta.pixel_delta(ts.row_height);
                        if delta.x.abs() > px(0.5) {
                            let cur = this.io.export_inspect_h_scroll_handle.offset();
                            let max_x = this.io.export_inspect_h_scroll_handle.max_offset().x;
                            let next_x = (cur.x + delta.x).clamp(-max_x, px(0.0));
                            if (next_x - cur.x).abs() > px(0.1) {
                                this.io.export_inspect_h_scroll_handle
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
                                    .id("exp-inspect-head-hscroll")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_x_scroll()
                                    .track_scroll(&self.io.export_inspect_h_scroll_handle)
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
                                                    .when(is_secret && mask_on, |d| {
                                                        d.bg(pal.amber_soft.opacity(0.45))
                                                    })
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
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(ts.caption)
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(if is_secret {
                                                                        pal.amber_warn
                                                                    } else {
                                                                        pal.ink_primary
                                                                    })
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
                    // 虚拟化数据行区
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .pr(sb_size)
                            .pb(sb_size)
                            .child(
                                uniform_list(
                                    "exp-inspect-vrows",
                                    preview_row_cnt.max(1),
                                    cx.processor(move |this, range: Range<usize>, _win, _cx| {
                                        let scroll_x =
                                            this.io.export_inspect_h_scroll_handle.offset().x;
                                        if rows_for_list.is_empty() {
                                            return vec![
                                                div()
                                                    .h(px(120.0))
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(ts.caption)
                                                    .text_color(pal.ink_faint)
                                                    .child("该表目前为 0 行空表（导出将保留完整表头结构）")
                                                    .into_any_element(),
                                            ];
                                        }
                                        range
                                            .map(|r_idx| {
                                                let row_cells = &rows_for_list[r_idx];
                                                let row_bg = if r_idx % 2 == 1 {
                                                    pal.grid().zebra
                                                } else {
                                                    pal.surface
                                                };
                                                div()
                                                    .h(ts.row_height)
                                                    .w_full()
                                                    .bg(row_bg)
                                                    .border_b_1()
                                                    .border_color(pal.hairline)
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
                                                                    .w(px(cols_total_w))
                                                                    .h_full()
                                                                    .ml(scroll_x)
                                                                    .flex()
                                                                    .children(
                                                                        cols_for_list
                                                                            .iter()
                                                                            .enumerate()
                                                                            .map(|(c_idx, col)| {
                                                                                let raw_opt =
                                                                                    row_cells
                                                                                        .get(c_idx)
                                                                                        .and_then(
                                                                                            |v| {
                                                                                                v.as_deref()
                                                                                            },
                                                                                        );
                                                                                let is_secret =
                                                                                    col.sensitivity
                                                                                        == SensitivityLevel::Secret;
                                                                                let (
                                                                                    display_txt,
                                                                                    is_null,
                                                                                    is_masked,
                                                                                ) = match raw_opt {
                                                                                    None => (
                                                                                        "—".to_string(),
                                                                                        true,
                                                                                        false,
                                                                                    ),
                                                                                    Some(v)
                                                                                        if is_secret
                                                                                            && mask_on =>
                                                                                    {
                                                                                        (
                                                                                            soften_secret_preview(v),
                                                                                            false,
                                                                                            true,
                                                                                        )
                                                                                    }
                                                                                    Some(v) => (
                                                                                        v.to_string(),
                                                                                        false,
                                                                                        false,
                                                                                    ),
                                                                                };
                                                                                div()
                                                                                    .w(px(
                                                                                        widths_for_list
                                                                                            [c_idx],
                                                                                    ))
                                                                                    .h_full()
                                                                                    .flex_shrink_0()
                                                                                    .px(px(10.0))
                                                                                    .border_r_1()
                                                                                    .border_color(
                                                                                        pal.hairline,
                                                                                    )
                                                                                    .overflow_hidden()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .when(
                                                                                        col.is_numeric
                                                                                            && !is_masked,
                                                                                        |d| {
                                                                                            d.justify_end()
                                                                                                .font_features(
                                                                                                    tabular_nums(),
                                                                                                )
                                                                                        },
                                                                                    )
                                                                                    .child(
                                                                                        if is_masked {
                                                                                            div()
                                                                                                .px(px(5.5))
                                                                                                .py(px(1.0))
                                                                                                .rounded(px(4.5))
                                                                                                .bg(pal.amber_soft)
                                                                                                .overflow_hidden()
                                                                                                .whitespace_nowrap()
                                                                                                .text_ellipsis()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.amber_warn)
                                                                                                .child(display_txt)
                                                                                                .into_any_element()
                                                                                        } else {
                                                                                            div()
                                                                                                .overflow_hidden()
                                                                                                .whitespace_nowrap()
                                                                                                .text_ellipsis()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(if is_null {
                                                                                                    pal.ink_faint
                                                                                                } else {
                                                                                                    pal.ink_primary
                                                                                                })
                                                                                                .child(display_txt)
                                                                                                .into_any_element()
                                                                                        },
                                                                                    )
                                                                            }),
                                                                    ),
                                                            ),
                                                    )
                                                    .into_any_element()
                                            })
                                            .collect()
                                    }),
                                )
                                .track_scroll(&self.io.export_inspect_scroll_handle)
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
                                Scrollbar::vertical(&self.io.export_inspect_scroll_handle)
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
                                Scrollbar::horizontal(&self.io.export_inspect_h_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    // 左下角（# 列下端）与右下角（双滚动条交汇处）精密收口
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
            // ── 极简底栏 ────────────────────────────────────────────────────────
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
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .child(format!(
                                "预演前 {} 行 · 完整导出共 {} · {} 列",
                                preview_row_cnt,
                                format_cn_table_rows(card.row_count, card.table_ref.is_view),
                                card.column_count
                            )),
                    )
                    .child(
                        div()
                            .text_color(if sel_cnt > 0 {
                                pal.jade_ok
                            } else {
                                pal.ink_faint
                            })
                            .child(dest_summary),
                    ),
            )
    }
}
