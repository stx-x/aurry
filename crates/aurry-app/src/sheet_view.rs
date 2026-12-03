use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aurry_core::DEFAULT_SHEET_WINDOW;
use aurry_proto::{
    ColumnProfile, ColumnProfileKind, ExportFormat, MutationKind, MutationPreview,
    SensitivityLevel, SheetColumn, SheetPage, SpatialStage, TemporalGranularity, WorkbenchAction,
};
use aurry_storage::LiveGlobalFilterEvent;
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_text, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::input::{Editor, Input};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio_util::sync::CancellationToken;

use crate::palette::{InkPalette, TypeScale};
use crate::sql_lsp::{format_python_code, format_sql_standard};
use crate::ui_kit::{mono_font_family, resolve_editor_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, CodeChamberMode, LiveGlobalFilterState};

pub(crate) const ROW_NUM_GUTTER_WIDTH: f32 = 62.0;
pub(crate) const COL_CHUNK_SIZE: usize = 24;
const BOTTOM_OVERSCROLL_ROWS: usize = 4;

/// 自适应垂直分块行数：宽表（≥32 列）使用 128 行/块减少 2× 内存与解压，窄表用 256 行/块
#[inline]
pub(crate) fn adaptive_row_block_size(col_count: usize) -> usize {
    if col_count >= 32 {
        128
    } else {
        (DEFAULT_SHEET_WINDOW as usize).max(128)
    }
}

/// 将首屏 `SheetPage.rows` 切片写入 2D 瓦片缓存（仅预热首列组，宽表其余列组按需 24 列投影秒拉）
pub(crate) fn seed_initial_tiles_into_cache(
    cache: &moka::sync::Cache<(u64, usize), Arc<Vec<Vec<Option<String>>>>>,
    page: &SheetPage,
) {
    if page.rows.is_empty() || page.columns.is_empty() {
        return;
    }
    let col_count = page.columns.len();
    let block_rows = adaptive_row_block_size(col_count);
    // 万行以上宽表首屏仅预热前 24 列（其余列由 2D 瓦片按需投影）；小表则一次性预热全部列组
    let max_chunks = if page.total_rows >= 10_000 && col_count > 32 {
        1
    } else {
        col_count.div_ceil(COL_CHUNK_SIZE)
    };

    for (rb_idx, row_slice) in page.rows.chunks(block_rows).enumerate() {
        for cc in 0..max_chunks {
            let c_start = cc * COL_CHUNK_SIZE;
            let c_end = (c_start + COL_CHUNK_SIZE).min(col_count);
            let tile: Vec<Vec<Option<String>>> = row_slice
                .iter()
                .map(|r| {
                    (c_start..c_end)
                        .map(|ci| r.get(ci).cloned().flatten())
                        .collect()
                })
                .collect();
            cache.insert((rb_idx as u64, cc), Arc::new(tile));
        }
    }
}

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

    /// 从 2D 瓦片缓存读取单个单元格：`None` 表示该瓦片尚未加载（渲染骨架），`Some(val_opt)` 表示真实值或 NULL
    pub(crate) fn get_cached_cell(
        &self,
        global_row: u64,
        col_idx: usize,
        col_count: usize,
    ) -> Option<Option<String>> {
        let block_rows = adaptive_row_block_size(col_count) as u64;
        let rb = global_row / block_rows;
        let in_b = (global_row % block_rows) as usize;
        let cc = col_idx / COL_CHUNK_SIZE;
        let in_c = col_idx % COL_CHUNK_SIZE;
        let tile = self.sheet_tile_cache.get(&(rb, cc))?;
        let row = tile.get(in_b)?;
        Some(row.get(in_c).cloned().flatten())
    }

    /// 切表/重查/筛排后重置 64 位视口与 2D 瓦片缓存，并按需后台异步静默校准估算行数
    pub(crate) fn reset_sheet_viewport(
        &mut self,
        page: Option<&SheetPage>,
        cx: &mut Context<Self>,
    ) {
        self.sheet_epoch = self.sheet_epoch.wrapping_add(1);
        self.sheet_fetch_cancel.cancel();
        self.sheet_fetch_cancel = CancellationToken::new();
        self.view_accel_task = None;
        self.sheet_tile_task = None;
        self.kernel.interrupt_ui();
        self.sheet_tile_cache.invalidate_all();
        self.sheet_fetch_in_flight = false;
        self.sheet_desired_tiles.clear();
        self.sheet_cached_col_widths.clear();
        self.sheet_cached_col_widths_epoch = 0;
        self.sheet_viewport_top_row = 0;
        self.sheet_viewport_sub_px = 0.0;
        self.highlighted_sheet_row = None;
        self.highlighted_sheet_col = None;
        self.column_spotlight_open = false;

        if let Some(p) = page {
            seed_initial_tiles_into_cache(&self.sheet_tile_cache, p);
            if p.row_count_estimated {
                let epoch = self.sheet_epoch;
                let sql = p.sql.clone();
                let direct_tbl = p.direct_table_sql.clone();
                let col_count = p.columns.len();
                let pool = self.kernel.read_pool();
                let cancel = self.sheet_fetch_cancel.clone();
                let kernel = self.kernel.clone();
                self.view_accel_task = Some(cx.spawn(async move |this, cx| {
                    // 留 300ms 给首屏渲染和用户即时滚动，绝不抢占 UI 读通道首帧
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    if cancel.is_cancelled() {
                        return;
                    }
                    let sql_bg = sql.clone();
                    let exact = cx
                        .background_executor()
                        .spawn(async move {
                            if cancel.is_cancelled() {
                                return None;
                            }
                            pool.count_and_accelerate_view(
                                &sql_bg,
                                direct_tbl.as_deref(),
                                col_count,
                            )
                            .ok()
                        })
                        .await;
                    if let Some((exact_rows, accelerated_tbl)) = exact {
                        let _ = this.update(cx, |this, cx| {
                            if this.sheet_epoch != epoch {
                                return;
                            }
                            if let Some(ref mut cur) = this.snapshot.sheet_page
                                && cur.sql == sql
                            {
                                cur.total_rows = exact_rows;
                                cur.row_count_estimated = false;
                                if let Some(ref mat) = accelerated_tbl
                                    && cur.direct_table_sql.is_none()
                                {
                                    cur.direct_table_sql = Some(mat.clone());
                                }
                                let sql_clone = cur.sql.clone();
                                let accel_clone = accelerated_tbl.clone();
                                kernel.fire_and_forget(
                                    move |k| {
                                        k.update_sheet_exact_row_count(
                                            &sql_clone,
                                            exact_rows,
                                            accel_clone,
                                        );
                                    },
                                    false,
                                );
                                cx.notify();
                            }
                        });
                    }
                }));
            }
        }
    }

    pub(crate) fn sheet_max_top_row(&self, total_rows: u64, row_h_px: f32) -> u64 {
        let vp_h = f32::from(self.sheet_viewport_bounds.lock().size.height);
        let eff_h = if vp_h > 40.0 { vp_h } else { 640.0 };
        let visible_full = ((eff_h / row_h_px.max(20.0)).floor() as u64).max(1);
        total_rows
            .saturating_add(BOTTOM_OVERSCROLL_ROWS as u64)
            .saturating_sub(visible_full)
    }

    pub(crate) fn scroll_sheet_by_delta_y(
        &mut self,
        delta_y_px: f32,
        row_h_px: f32,
        total_rows: u64,
        cx: &mut Context<Self>,
    ) {
        if total_rows == 0 || delta_y_px.abs() < 0.05 {
            return;
        }
        let max_top = self.sheet_max_top_row(total_rows, row_h_px);
        let row_h = (row_h_px.max(20.0)) as f64;
        let cur_rows = (self.sheet_viewport_top_row as f64)
            + (self.sheet_viewport_sub_px as f64) / row_h;
        // 向下滚时 delta_y_px 为负，需增加行号
        let next_rows = (cur_rows - (delta_y_px as f64) / row_h).clamp(0.0, max_top as f64);
        let next_top = next_rows.floor() as u64;
        let next_sub = if next_top >= max_top {
            0.0
        } else {
            ((next_rows - next_top as f64) * row_h) as f32
        };
        if next_top != self.sheet_viewport_top_row
            || (next_sub - self.sheet_viewport_sub_px).abs() > 0.1
        {
            self.sheet_viewport_top_row = next_top;
            self.sheet_viewport_sub_px = next_sub;
            cx.notify();
        }
    }

    pub(crate) fn drag_sheet_vscroll_to_mouse_y(
        &mut self,
        mouse_y: f32,
        grab_offset_in_thumb: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let total_rows = page.total_rows;
        if total_rows == 0 {
            return;
        }
        let ts = TypeScale::from_sizes(
            self.snapshot.settings.ui_font_size,
            self.snapshot.settings.editor_font_size,
        );
        let row_h_px = f32::from(ts.row_height).max(20.0);
        let max_top = self.sheet_max_top_row(total_rows, row_h_px);
        if max_top == 0 {
            return;
        }

        let track = *self.sheet_vtrack_bounds.lock();
        let track_h = f32::from(track.size.height);
        if track_h <= 10.0 {
            return;
        }
        let vp_h = f32::from(self.sheet_viewport_bounds.lock().size.height).max(480.0);
        let vis_rows = (vp_h / row_h_px) as f64;
        let total_with_over = (total_rows as f64) + (BOTTOM_OVERSCROLL_ROWS as f64);
        let thumb_h = ((vis_rows / total_with_over).clamp(0.025, 1.0) * (track_h as f64))
            .max(28.0)
            .min(track_h as f64);
        let travel_h = ((track_h as f64) - thumb_h).max(1.0);
        let rel_y = (mouse_y - f32::from(track.origin.y) - grab_offset_in_thumb) as f64;
        let ratio = (rel_y / travel_h).clamp(0.0, 1.0);
        let next_top = ((ratio * (max_top as f64)).round() as u64).min(max_top);

        if next_top != self.sheet_viewport_top_row || self.sheet_viewport_sub_px != 0.0 {
            self.sheet_viewport_top_row = next_top;
            self.sheet_viewport_sub_px = 0.0;
            cx.notify();
        }
    }

    pub(crate) fn jump_sheet_to_row(&mut self, target_row: u64, cx: &mut Context<Self>) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let ts = TypeScale::from_sizes(
            self.snapshot.settings.ui_font_size,
            self.snapshot.settings.editor_font_size,
        );
        let row_h_px = f32::from(ts.row_height).max(20.0);
        let max_top = self.sheet_max_top_row(page.total_rows, row_h_px);
        self.sheet_viewport_top_row = target_row.min(max_top);
        self.sheet_viewport_sub_px = 0.0;
        cx.notify();
    }

    pub(crate) fn copy_entire_row(&mut self, global_row: u64, cx: &mut Context<Self>) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let col_count = page.columns.len();
        let mut cells = Vec::with_capacity(col_count);
        for c in 0..col_count {
            let txt = self
                .get_cached_cell(global_row, c, col_count)
                .flatten()
                .unwrap_or_default()
                .replace(['\t', '\n'], " ");
            cells.push(txt);
        }
        cx.write_to_clipboard(ClipboardItem::new_string(cells.join("\t")));
        self.show_ephemeral_toast("已复制整行", cx);
    }

    /// v4.5.1 单通道串行最新优先 2D 瓦片取数器：
    /// - 任意时刻最多只有 1 个 UI 读查询在执行，绝不堆积、绝不抢锁、绝不卡死系统；
    /// - 每次只向 DuckDB 投影当前可视列组（24 列），200 列宽表减负 88%；
    /// - 拖拽滚动条期间静默节流，松手瞬间立即拉取落点；
    /// - 无论成功或被打断，只要当前可视区仍有缺失瓦片就会自动续拉，数学上杜绝 512 行卡死！
    pub(crate) fn ensure_visible_tiles_loaded(
        &mut self,
        vis_start: u64,
        vis_end: u64,
        col_start: usize,
        col_end: usize,
        total_rows: u64,
        cx: &mut Context<Self>,
    ) {
        if total_rows == 0 || vis_start >= total_rows || col_start >= col_end {
            return;
        }
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let col_count = page.columns.len();
        if col_count == 0 {
            return;
        }
        let block_rows = adaptive_row_block_size(col_count) as u64;
        let first_rb = vis_start / block_rows;
        let last_rb = vis_end.saturating_sub(1) / block_rows;
        let first_cc = col_start / COL_CHUNK_SIZE;
        let last_cc = col_end.saturating_sub(1) / COL_CHUNK_SIZE;

        let mut desired = Vec::with_capacity(6);
        for rb in first_rb..=last_rb {
            for cc in first_cc..=last_cc {
                desired.push((rb, cc));
            }
        }
        // 仅在非拖拽且可视区不跨多块时附带 1 块向下预读
        let max_rb = total_rows.saturating_sub(1) / block_rows;
        if self.sheet_vscroll_dragging.is_none() && last_rb < max_rb {
            let next_rb = last_rb + 1;
            for cc in first_cc..=last_cc {
                if !desired.contains(&(next_rb, cc)) {
                    desired.push((next_rb, cc));
                }
            }
        }
        self.sheet_desired_tiles = desired;

        // 拖拽滚动条时跳过即时查询，保持 120 FPS 丝滑跟手（松手或停顿即刻加载落点）
        if self.sheet_vscroll_dragging.is_some() {
            return;
        }

        let has_missing = self
            .sheet_desired_tiles
            .iter()
            .any(|k| !self.sheet_tile_cache.contains_key(k));
        if !has_missing || self.sheet_fetch_in_flight {
            return;
        }

        self.sheet_fetch_in_flight = true;
        let epoch = self.sheet_epoch;
        self.sheet_tile_task = Some(cx.spawn(async move |this, cx| {
            loop {
                // 每次循环从 UI 取走当前最新可视区里第一块尚未缓存的瓦片
                let next_job = this.update(cx, |this, _| {
                    if this.sheet_epoch != epoch || this.sheet_vscroll_dragging.is_some() {
                        this.sheet_fetch_in_flight = false;
                        return None;
                    }
                    let target = this
                        .sheet_desired_tiles
                        .iter()
                        .copied()
                        .find(|k| !this.sheet_tile_cache.contains_key(k));
                    let Some((rb, cc)) = target else {
                        this.sheet_fetch_in_flight = false;
                        return None;
                    };
                    let page = this.snapshot.sheet_page.as_ref()?;
                    let col_count = page.columns.len();
                    let block_rows = adaptive_row_block_size(col_count) as u64;
                    let c_start = cc * COL_CHUNK_SIZE;
                    let c_end = (c_start + COL_CHUNK_SIZE).min(col_count);
                    let proj_cols: Vec<String> = page.columns[c_start..c_end]
                        .iter()
                        .map(|c| c.name.clone())
                        .collect();
                    Some((
                        rb,
                        cc,
                        page.sql.clone(),
                        page.direct_table_sql.clone(),
                        page.view_rid_table.clone(),
                        proj_cols,
                        rb * block_rows,
                        block_rows,
                        page.total_rows,
                        this.kernel.read_pool(),
                    ))
                });

                let Ok(Some((
                    rb,
                    cc,
                    sql,
                    direct_tbl,
                    view_rid_tbl,
                    proj_cols,
                    offset,
                    limit,
                    total_r,
                    pool,
                ))) = next_job
                else {
                    break;
                };

                let fetched = cx
                    .background_executor()
                    .spawn(async move {
                        pool.fetch_sheet_tile_projected(
                            &sql,
                            direct_tbl.as_deref(),
                            view_rid_tbl.as_deref(),
                            &proj_cols,
                            offset,
                            limit,
                            total_r,
                        )
                    })
                    .await;

                let mut should_break = false;
                let mut had_err = false;
                let _ = this.update(cx, |this, cx| {
                    if this.sheet_epoch != epoch {
                        this.sheet_fetch_in_flight = false;
                        should_break = true;
                        return;
                    }
                    match fetched {
                        Ok(rows) => {
                            this.sheet_tile_cache.insert((rb, cc), Arc::new(rows));
                            cx.notify();
                        }
                        Err(_) => {
                            had_err = true;
                        }
                    }
                });
                if should_break {
                    break;
                }
                if had_err {
                    // 若查询因短暂打断报错，退避 50ms 后自动复查是否仍需重试，绝不死锁或永久空窗
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
            }
        }));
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

        let col_count = page.columns.len();
        let mut lines = Vec::new();
        let mut copied_rows = 0usize;
        for global_r in r_min..=end_r.min(r_min + 5_000) {
            let mut row_hit = false;
            let mut cells = Vec::new();
            for c in c_min..=c_max.min(col_count.saturating_sub(1)) {
                if let Some(val_opt) = self.get_cached_cell(global_r as u64, c, col_count) {
                    row_hit = true;
                    cells.push(val_opt.unwrap_or_default().replace(['\t', '\n'], " "));
                } else {
                    cells.push(String::new());
                }
            }
            if row_hit {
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

        let col_count = page.columns.len();
        for global_r in r_min..=r_max.min(r_min + 4_000) {
            for c in c_min..=c_max.min(col_count.saturating_sub(1)) {
                if let Some(Some(raw)) = self.get_cached_cell(global_r as u64, c, col_count)
                    && let Ok(v) = raw.replace(',', "").parse::<f64>()
                {
                    num_count += 1;
                    num_sum += v;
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
                let row_prefix = if p.row_count_estimated { "~" } else { "" };
                format!(
                    "{}{} · {} 列 · {} 毫秒",
                    row_prefix,
                    format_cn_rows(p.total_rows),
                    p.columns.len(),
                    p.elapsed_ms
                )
            })
            .unwrap_or_default();

        let selection_summary = page_opt.and_then(|p| self.compute_selection_summary(p));
        let is_python_mode = self.code_chamber_mode == CodeChamberMode::Python;
        let has_sql_selection = if is_python_mode {
            !self
                .python_editor
                .read(cx)
                .selected_text()
                .to_string()
                .trim()
                .is_empty()
        } else {
            !self
                .sql_editor
                .read(cx)
                .selected_text()
                .to_string()
                .trim()
                .is_empty()
        };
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
                    // 一体化双引擎代码舱标志性图标药丸（无 X 关闭键：点 SQL 开/关 SQL，点 Py 开/关 Py，互点秒切；展开时同步露出运行/格式化/注释纯图标）
                    .child({
                        let sql_active = sql_open && !is_python_mode;
                        let py_active = sql_open && is_python_mode;
                        let run_tip = if is_python_mode {
                            if has_sql_selection {
                                "运行选中 Python 片段 (⌘↵)"
                            } else {
                                "运行 Python 剧本 (⌘↵)"
                            }
                        } else if has_sql_selection {
                            "运行选中 SQL 片段 (⌘↵)"
                        } else {
                            "运行 SQL (⌘↵)"
                        };
                        let fmt_tip = if is_python_mode {
                            "格式化 Python 代码"
                        } else {
                            "格式化 SQL"
                        };

                        div()
                            .h(px(28.0))
                            .pl(px(3.0))
                            .pr(if sql_open { px(6.0) } else { px(3.0) })
                            .rounded_full()
                            .bg(if sql_open {
                                if pal.is_dark {
                                    rgba(0x131D2EFF).into()
                                } else {
                                    rgba(0xEFF6FFFF).into()
                                }
                            } else {
                                pal.glass_pill
                            })
                            .border_1()
                            .border_color(if py_active {
                                pal.pulse.opacity(0.58)
                            } else if sql_active {
                                pal.accent_border
                            } else {
                                pal.border_strong
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            // SQL 与 Python 精工钛金徽标双开关（标志性图标 + 等宽字标，再点即收起，互点秒切）
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.5))
                                    .child(
                                        div()
                                            .id("top-chamber-mode-sql")
                                            .cursor_pointer()
                                            .h(px(22.0))
                                            .px(px(9.0))
                                            .rounded_full()
                                            .when(sql_active, |d| {
                                                d.bg(pal.accent)
                                                    .shadow(pal.hud_glow_shadow(false))
                                            })
                                            .when(!sql_active, |d| {
                                                d.hover(|s| s.bg(pal.surface_hover))
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(4.5))
                                            .tooltip(move |window, cx| {
                                                let tip = if sql_active {
                                                    "收起 DuckDB SQL 编辑器"
                                                } else {
                                                    "打开 DuckDB SQL 编辑器"
                                                };
                                                Tooltip::new(tip).build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                if this.sql_pane_open
                                                    && this.code_chamber_mode == CodeChamberMode::Sql
                                                {
                                                    this.sql_pane_open = false;
                                                } else {
                                                    this.sql_pane_open = true;
                                                    this.code_chamber_mode = CodeChamberMode::Sql;
                                                    this.sql_editor
                                                        .update(cx, |ed, cx| ed.focus(win, cx));
                                                }
                                                cx.notify();
                                            }))
                                            .child(vec_icon(
                                                IconName::Database,
                                                11.5,
                                                if sql_active {
                                                    pal.accent_fg
                                                } else {
                                                    pal.accent
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if sql_active {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.ink_secondary
                                                    })
                                                    .child("SQL"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("top-chamber-mode-py")
                                            .cursor_pointer()
                                            .h(px(22.0))
                                            .px(px(9.0))
                                            .rounded_full()
                                            .when(py_active, |d| {
                                                d.bg(pal.pulse)
                                                    .shadow(pal.hud_glow_shadow(false))
                                            })
                                            .when(!py_active, |d| {
                                                d.hover(|s| s.bg(pal.surface_hover))
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(4.5))
                                            .tooltip(move |window, cx| {
                                                let tip = if py_active {
                                                    "收起 Python 编辑器"
                                                } else {
                                                    "打开 Python 编辑器"
                                                };
                                                Tooltip::new(tip).build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                if this.sql_pane_open
                                                    && this.code_chamber_mode
                                                        == CodeChamberMode::Python
                                                {
                                                    this.sql_pane_open = false;
                                                } else {
                                                    this.sql_pane_open = true;
                                                    this.code_chamber_mode =
                                                        CodeChamberMode::Python;
                                                    this.python_editor
                                                        .update(cx, |ed, cx| ed.focus(win, cx));
                                                }
                                                cx.notify();
                                            }))
                                            .child(vec_icon(
                                                IconName::CodeXml,
                                                12.0,
                                                if py_active {
                                                    pal.accent_fg
                                                } else {
                                                    pal.pulse
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if py_active {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.ink_secondary
                                                    })
                                                    .child("PY"),
                                            ),
                                    ),
                            )
                            // 展开态自然延伸：发丝分隔线 + 圆形触感悬浮槽（运行 / 格式化 / 注释）
                            .when(sql_open, |pill| {
                                pill.child(
                                    div()
                                        .mx(px(6.5))
                                        .w(px(1.0))
                                        .h(px(12.0))
                                        .bg(pal.border_strong),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        // 1. 运行（翡翠绿圆形触感槽）
                                        .child(
                                            div()
                                                .id("top-run-sql-icon")
                                                .cursor_pointer()
                                                .size(px(22.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.jade_soft))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(run_tip).build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.run_active_code_editor(window, cx);
                                                }))
                                                .child(vec_icon(IconName::Play, 12.5, pal.jade_ok)),
                                        )
                                        // 2. 格式化（SQL 与 Python 均支持原地无跳转格式化）
                                        .child(
                                            div()
                                                .id("top-fmt-sql-icon")
                                                .cursor_pointer()
                                                .size(px(22.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.accent_soft))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(fmt_tip).build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    match this.code_chamber_mode {
                                                        CodeChamberMode::Sql => {
                                                            this.format_editor_in_place(
                                                                &this.sql_editor.clone(),
                                                                format_sql_standard,
                                                                win,
                                                                cx,
                                                            );
                                                        }
                                                        CodeChamberMode::Python => {
                                                            this.format_editor_in_place(
                                                                &this.python_editor.clone(),
                                                                format_python_code,
                                                                win,
                                                                cx,
                                                            );
                                                        }
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    IconName::WandSparkles,
                                                    12.5,
                                                    pal.pulse,
                                                )),
                                        )
                                        // 3. 注释（暖琥珀金圆形触感槽，SQL 用 -- / Python 用 #）
                                        .child(
                                            div()
                                                .id("top-comment-sql-icon")
                                                .cursor_pointer()
                                                .size(px(22.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.amber_soft))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("切换行注释 (⌘/)")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.toggle_active_editor_comments(win, cx);
                                                }))
                                                .child(vec_icon(
                                                    IconName::MessageSquareCode,
                                                    12.5,
                                                    pal.amber_warn,
                                                )),
                                        ),
                                )
                            })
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
                            .size(px(220.0))
                            .size_range(px(108.0)..Pixels::MAX)
                            .flex_none()
                            .visible(self.sql_pane_open)
                            .child(sql_panel),
                        resizable_panel()
                            .size_range(px(80.0)..Pixels::MAX)
                            .child(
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
                page_opt
                    .clone()
                    .filter(|_| pending_mut.is_none() && self.export_popover_open),
                |el, page| el.child(self.render_export_format_popover(page, pal, ts, cx)),
            )
            .when_some(
                page_opt.filter(|_| {
                    pending_mut.is_none() && (self.sheet_search_open || self.column_spotlight_open)
                }),
                |el, page| el.child(self.render_sheet_spotlight_bar(page, pal, ts, cx)),
            )
    }

    pub(crate) fn toggle_column_spotlight(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_any_open = self.sheet_search_open || self.column_spotlight_open;
        self.column_spotlight_open = !self.column_spotlight_open;
        if self.column_spotlight_open {
            if !was_any_open {
                self.spotlight_anim_epoch = self.spotlight_anim_epoch.wrapping_add(1);
            }
            self.sheet_search_open = false;
            self.export_popover_open = false;
            self.db_menu_open = false;
            self.open_filter_column = None;
            self.column_spotlight_input.update(cx, |inp, cx| {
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

    /// 精确计算目标列横向像素偏移并秒跳至舒适可视位置，同时自动高亮整列（200 列宽表秒级找列）
    pub(crate) fn jump_sheet_to_column(&mut self, col_idx: usize, cx: &mut Context<Self>) {
        let Some(page) = self.snapshot.sheet_page.clone() else {
            return;
        };
        if col_idx >= page.columns.len() {
            return;
        }
        let mut x_acc = 0.0f32;
        for i in 0..col_idx {
            let w = self
                .sheet_cached_col_widths
                .get(i)
                .copied()
                .unwrap_or_else(|| self.effective_col_width(&page.columns[i], &page.rows, i));
            x_acc += w;
        }
        let max_x = f32::from(self.sheet_h_scroll_handle.max_offset().x).max(0.0);
        let target_x = if max_x > 0.5 {
            (x_acc - 72.0).clamp(0.0, max_x)
        } else {
            (x_acc - 72.0).max(0.0)
        };
        self.sheet_h_scroll_handle
            .set_offset(point(px(-target_x), px(0.0)));
        self.highlighted_sheet_col = Some(col_idx);
        self.focused_sheet_column = Some(page.columns[col_idx].name.clone());
        self.column_spotlight_open = false;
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
    fn render_sheet_spotlight_bar(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_col_mode = self.column_spotlight_open && !self.sheet_search_open;
        let anim_epoch = self.spotlight_anim_epoch;

        // 过滤行模式状态（纯输入态，按回车才真正触发筛选并自动收起）
        let search_input_val = self.sheet_search_input.read(cx).value().to_string();
        let search_trimmed = search_input_val.trim().to_string();
        let applied_q = page.global_search_query.clone();
        let has_typed = !search_trimmed.is_empty();
        let is_filtered = applied_q.is_some();

        // 定位列模式状态
        let col_query = self.column_spotlight_input.read(cx).value().to_string();
        let total_cols = page.columns.len();
        let hi_col = self.highlighted_sheet_col;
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

        // 光学放大镜轻柔弹性曲线（easeOutBack：约 2.8% 微幅光学聚焦回弹，120Hz 丝滑落位）
        let loupe_spring = |t: f32| -> f32 {
            let c1: f32 = 1.15;
            let c3: f32 = c1 + 1.0;
            let u = t.clamp(0.0, 1.0) - 1.0;
            1.0 + c3 * u * u * u + c1 * u * u
        };
        let veil_base: Hsla = if pal.is_dark {
            rgba(0x02061724).into()
        } else {
            rgba(0x0F172A12).into()
        };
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
                                Input::new(&self.column_spotlight_input).appearance(false)
                            } else {
                                Input::new(&self.sheet_search_input).appearance(false)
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
                                        if !this.column_spotlight_open {
                                            this.toggle_column_spotlight(win, cx);
                                        } else {
                                            this.sheet_search_open = false;
                                            this.column_spotlight_input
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
                                                .text_size(px(9.5))
                                                .text_color(pal.ink_faint)
                                                .child(col.short_type_badge()),
                                        )
                                }))
                                .when(needs_spacer, |row| row.child(div().flex_1().min_w_0()))
                        })),
                )
            })
            .with_animation(
                ("sheet-spotlight-loupe-card", anim_epoch),
                Animation::new(Duration::from_millis(260)).with_easing(loupe_spring),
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
                Animation::new(Duration::from_millis(180)),
                move |veil, t| veil.bg(veil_base.opacity(t.clamp(0.0, 1.0))),
            )
    }

    pub(crate) fn open_sheet_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_any_open = self.sheet_search_open || self.column_spotlight_open;
        if !was_any_open {
            self.spotlight_anim_epoch = self.spotlight_anim_epoch.wrapping_add(1);
        }
        self.sheet_search_open = true;
        self.column_spotlight_open = false;
        self.export_popover_open = false;
        self.db_menu_open = false;
        self.open_filter_column = None;
        let current_applied = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| p.global_search_query.clone())
            .unwrap_or_default();
        let cur_input = self.sheet_search_input.read(cx).value().to_string();
        if cur_input != current_applied {
            self.sheet_search_input.update(cx, |inp, cx| {
                inp.set_value(current_applied, window, cx);
                inp.focus(window, cx);
            });
        } else {
            self.sheet_search_input.update(cx, |inp, cx| {
                inp.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn close_sheet_search(&mut self, cx: &mut Context<Self>) {
        self.sheet_search_open = false;
        self.column_spotlight_open = false;
        cx.notify();
    }

    /// 中断并清空当前流式全表筛选（切换表/重新排序/取消筛选时调用，零任务残留）
    pub(crate) fn cancel_live_global_filter(&mut self, cx: &mut Context<Self>) {
        if let Some(ref lf) = self.live_filter {
            lf.cancel_flag.store(true, Ordering::Relaxed);
            self.kernel.interrupt_ui();
        }
        self.live_filter_seq = self.live_filter_seq.wrapping_add(1);
        self.live_filter_task = None;
        self.live_filter = None;
        self.first_row_fx_active = false;
        self.first_row_fx_task = None;
        cx.notify();
    }

    /// 中途手动停止流式扫描，保留截至目前已扫出的全部命中行供浏览
    pub(crate) fn stop_live_global_filter_keep_rows(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut lf) = self.live_filter {
            lf.cancel_flag.store(true, Ordering::Relaxed);
            lf.scanning = false;
            lf.stopped_early = true;
            lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
            self.kernel.interrupt_ui();
        }
        self.live_filter_task = None;
        cx.notify();
    }

    /// 零闪烁无缝接管：流式筛选完成后把 `KernelActor` 采纳的页结果直接注入 2D 瓦片缓存，不跳滚动条
    pub(crate) fn adopt_live_filter_into_sheet_cache(&mut self, page: Option<&SheetPage>) {
        self.sheet_epoch = self.sheet_epoch.wrapping_add(1);
        self.sheet_tile_task = None;
        self.sheet_tile_cache.invalidate_all();
        self.sheet_fetch_in_flight = false;
        self.sheet_desired_tiles.clear();
        if let Some(p) = page {
            seed_initial_tiles_into_cache(&self.sheet_tile_cache, p);
        }
        self.live_filter = None;
        self.live_filter_task = None;
    }

    /// 清除全表筛选、恢复完整数据表并自动收起浮窗
    pub(crate) fn clear_sheet_global_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet_search_open = false;
        self.column_spotlight_open = false;
        self.cancel_live_global_filter(cx);
        self.sheet_search_input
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
        let raw = self.sheet_search_input.read(cx).value().trim().to_string();
        self.sheet_search_open = false;
        self.column_spotlight_open = false;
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

        // 中断旧任务并立刻将表格清空至 0 行（零旧数据残留，静待首行抵达）
        if let Some(ref prev) = self.live_filter {
            prev.cancel_flag.store(true, Ordering::Relaxed);
        }
        self.sheet_tile_task = None;
        self.view_accel_task = None;
        self.kernel.interrupt_ui();

        self.live_filter_seq = self.live_filter_seq.wrapping_add(1);
        let seq = self.live_filter_seq;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_for_worker = cancel_flag.clone();

        self.sheet_viewport_top_row = 0;
        self.sheet_viewport_sub_px = 0.0;
        self.selection_anchor = None;
        self.selection_focus = None;
        self.highlighted_sheet_row = None;
        self.first_row_fx_active = false;
        self.first_row_fx_task = None;

        self.live_filter = Some(LiveGlobalFilterState {
            seq,
            query: query.clone(),
            rows: Vec::new(),
            total_matched: 0,
            scanning: true,
            stopped_early: false,
            started_at: Instant::now(),
            elapsed_ms: 0,
            cancel_flag,
        });
        cx.notify();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LiveGlobalFilterEvent>();
        let pool = self.kernel.read_pool();
        let query_worker = query.clone();
        let max_buf = (DEFAULT_SHEET_WINDOW as usize).max(512);

        // 在独立 OS 线程运行 DuckDB 游标流式扫描（零 Tokio reactor 依赖，绝不阻塞 GPUI 主线程）
        std::thread::spawn(move || {
            let tx_err = tx.clone();
            if let Err(err) = pool.stream_global_filter_on_pool(
                &base_sql,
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
                        if let Some(ref mut lf) = this.live_filter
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
        self.live_filter_task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(first_ev) = rx.recv().await {
                // 合并同一帧内已就绪的所有事件，确保 120FPS 流畅不卡顿
                let mut events = vec![first_ev];
                while let Ok(more) = rx.try_recv() {
                    events.push(more);
                }
                let mut finished = false;
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.live_filter_seq != seq {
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
                                if let Some(ref mut lf) = this.live_filter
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
                                if trigger_first_row_fx {
                                    // 首行抵达瞬间 -> 点燃科幻光学放大镜聚焦动效（860ms 后自动优雅消隐）
                                    this.first_row_fx_epoch =
                                        this.first_row_fx_epoch.wrapping_add(1);
                                    let fx_epoch = this.first_row_fx_epoch;
                                    this.first_row_fx_active = true;
                                    this.first_row_fx_task = Some(cx.spawn(async move |this, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(860))
                                            .await;
                                        let _ = this.update(cx, |this, cx| {
                                            if this.first_row_fx_epoch == fx_epoch {
                                                this.first_row_fx_active = false;
                                                cx.notify();
                                            }
                                        });
                                    }));
                                }
                                cx.notify();
                            }
                            LiveGlobalFilterEvent::Progress { total_matched } => {
                                if let Some(ref mut lf) = this.live_filter
                                    && lf.seq == seq
                                {
                                    lf.total_matched = total_matched;
                                    lf.elapsed_ms = lf.started_at.elapsed().as_millis() as u64;
                                    cx.notify();
                                }
                            }
                            LiveGlobalFilterEvent::Done {
                                filtered_sql,
                                total_matched,
                                elapsed_ms,
                                cancelled,
                            } => {
                                finished = true;
                                let mut adopted_rows: Option<Vec<Vec<Option<String>>>> = None;
                                if let Some(ref mut lf) = this.live_filter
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
                                if let Some(initial_rows) = adopted_rows {
                                    this.apply_action(
                                        WorkbenchAction::AdoptGlobalTableFilterResult {
                                            query: query_done.clone(),
                                            filtered_sql,
                                            total_rows: total_matched,
                                            initial_rows,
                                            elapsed_ms,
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
                                this.live_filter = None;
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
        }));
    }

    /// 首行抵达瞬间触发的「科幻光学放大镜聚焦 + 横向光子扫描刃」120Hz GPU 动效叠加层（非阻塞，820ms 自动消隐，零永久高亮）
    fn render_first_row_scifi_magnifier_overlay(
        &self,
        row_h_px: f32,
        pal: InkPalette,
    ) -> impl IntoElement {
        let fx_epoch = self.first_row_fx_epoch;
        let cyan: Hsla = rgb(0x38BDF8).into();
        let ice: Hsla = rgb(0xE0F2FE).into();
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
                                        .bg(if is_dark {
                                            rgba(0x0EA5E928)
                                        } else {
                                            rgba(0x38BDF824)
                                        })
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
                                .bg(if is_dark {
                                    rgba(0x0C4A6ECC)
                                } else {
                                    rgba(0xE0F2FEE6)
                                })
                                .border_1()
                                .border_color(cyan.opacity(0.85))
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_dark { ice } else { accent })
                                .child("LOCKED · #1"),
                        )
                },
            )
    }

    /// 表格清空等待首行抵达期间的「量子激光雷达扫描」空画布态
    fn render_live_filter_empty_stage(
        &self,
        lf: &LiveGlobalFilterState,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cyan: Hsla = rgb(0x38BDF8).into();
        let ice: Hsla = rgb(0xE0F2FE).into();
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
        let can_choose_scope = (!page.active_filters.is_empty()
            || page.global_search_query.is_some())
            && focused_table.is_some();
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

    /// 极简纯净 SQL / Python 双引擎编辑器（切换与动作全部收敛于顶栏药丸，编辑区零多余栏位）
    fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor_font =
            resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let is_py = self.code_chamber_mode == CodeChamberMode::Python;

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
            // 核心代码编辑区（SQL / Python 各自独立保留草稿与光标，切换零丢失）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .font_family(editor_font)
                    .text_size(ts.code)
                    .child(if is_py {
                        Editor::new(&self.python_editor)
                            .h(relative(1.0))
                            .bordered(false)
                            .into_any_element()
                    } else {
                        Editor::new(&self.sql_editor)
                            .h(relative(1.0))
                            .bordered(false)
                            .into_any_element()
                    }),
            )
            // SQL 模式：报错横条
            .when(!is_py, |el| {
                el.when_some(self.last_sql_error.clone(), |el, err_msg| {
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
            })
            // Python 模式：实时运行态进度条 + 本地沙箱运行回执控制台
            .when(is_py && self.python_running, |el| {
                let elapsed_lbl = self
                    .python_started_at
                    .map(|t| {
                        let s = t.elapsed().as_secs_f32();
                        if s < 10.0 {
                            format!("{:.1}s", s)
                        } else {
                            format!("{:.0}s", s)
                        }
                    })
                    .unwrap_or_else(|| "0.0s".to_string());
                el.child(
                    div()
                        .w_full()
                        .px(px(11.0))
                        .py(px(6.5))
                        .rounded(px(8.0))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border)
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
                                .child(div().size(px(7.0)).rounded_full().bg(pal.accent))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child("Python 剧本执行中（含底层 DuckDB 计算）…"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_secondary)
                                        .child(elapsed_lbl),
                                ),
                        )
                        .child(
                            div()
                                .id("cancel-py-chamber-btn")
                                .cursor_pointer()
                                .h(px(20.0))
                                .px(px(9.0))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_heavy_op(cx);
                                }))
                                .child("停止运行"),
                        ),
                )
            })
            .when(is_py && !self.python_running, |el| {
                el.when_some(self.last_python_output.clone(), |el, res| {
                    let accent_col = if res.ok {
                        pal.jade_ok
                    } else {
                        pal.cinnabar_danger
                    };
                    let copy_out = if res.stdout.is_empty() {
                        res.summary.clone()
                    } else {
                        res.stdout.clone()
                    };
                    el.child(
                        div()
                            .w_full()
                            .max_h(px(220.0))
                            .rounded(px(8.0))
                            .bg(if res.ok {
                                pal.surface_subtle
                            } else {
                                pal.cinnabar_soft
                            })
                            .border_1()
                            .border_color(if res.ok {
                                pal.hairline
                            } else {
                                pal.cinnabar_danger
                            })
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(4.5))
                                    .border_b_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(accent_col),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(accent_col)
                                                    .child(if res.ok {
                                                        format!(
                                                            "{} · {}ms",
                                                            res.summary, res.elapsed_ms
                                                        )
                                                    } else {
                                                        res.summary.clone()
                                                    }),
                                            )
                                            .when(!res.created_tables.is_empty(), |row| {
                                                let lbl = res
                                                    .created_tables
                                                    .iter()
                                                    .map(|(n, r)| format!("{}({}行)", n, r))
                                                    .collect::<Vec<_>>()
                                                    .join("、");
                                                row.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.jade_soft)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.jade_ok)
                                                        .child(format!("新表: {}", lbl)),
                                                )
                                            })
                                            .when(!res.exported_files.is_empty(), |row| {
                                                row.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.accent_soft)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.accent)
                                                        .child(format!(
                                                            "已导出 {} 份",
                                                            res.exported_files.len()
                                                        )),
                                                )
                                            })
                                            .when(res.charts_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.pulse_soft)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.pulse)
                                                        .child(format!(
                                                            "图表 {} 张",
                                                            res.charts_count
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .id("copy-py-console-out")
                                                    .cursor_pointer()
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .hover(|s| s.text_color(pal.ink_primary))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    copy_out.clone(),
                                                                ),
                                                            );
                                                            this.show_ephemeral_toast(
                                                                "已复制 Python 输出",
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child("复制"),
                                            )
                                            .child(
                                                div()
                                                    .id("dismiss-py-out")
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.last_python_output = None;
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::X,
                                                        11.5,
                                                        pal.ink_muted,
                                                    )),
                                            ),
                                    ),
                            )
                            .when(!res.stdout.trim().is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .id("py-console-scroll")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .font_family(mono_font_family())
                                        .text_size(px(11.0))
                                        .line_height(relative(1.48))
                                        .text_color(if res.ok {
                                            pal.ink_secondary
                                        } else {
                                            pal.cinnabar_danger
                                        })
                                        .child(res.stdout),
                                )
                            }),
                    )
                })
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

    /// 120 FPS 千万行 64 位双向虚拟数据表（零 f32 精度溢出 · 水平列虚拟化 · 行+当前格跟手 · 精准列锚定漏斗筛选）
    fn render_virtualized_sheet_grid(
        &mut self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cols = page.columns.clone();
        let col_count = cols.len();
        let is_live_filtering = self.live_filter.is_some();
        let total_rows_u64 = self
            .live_filter
            .as_ref()
            .map(|lf| lf.rows.len() as u64)
            .unwrap_or(page.total_rows);
        let sort_states = page.sort_states.clone();
        let active_filters = page.active_filters.clone();
        let focused_tbl = self.snapshot.focused_table.clone();

        // 缓存每列宽度（同一 sheet_epoch 零重复计算 visual_char_width，200 列宽表滚屏零 CPU 开销）
        if self.sheet_cached_col_widths_epoch != self.sheet_epoch
            || self.sheet_cached_col_widths.len() != col_count
        {
            self.sheet_cached_col_widths = cols
                .iter()
                .enumerate()
                .map(|(i, c)| self.effective_col_width(c, &page.rows, i))
                .collect();
            self.sheet_cached_col_widths_epoch = self.sheet_epoch;
        }
        let col_px_widths = self.sheet_cached_col_widths.clone();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();
        let sb_size = Scrollbar::width();

        let profile_visible =
            self.column_profile.is_some() || self.profile_loading_col.is_some();
        let grid_avail_w = (f32::from(window.viewport_size().width)
            - if profile_visible { 368.0 } else { 0.0 })
        .max(340.0);

        let vp_bounds = *self.sheet_viewport_bounds.lock();
        let viewport_w = if f32::from(vp_bounds.size.width) > 100.0 {
            f32::from(vp_bounds.size.width)
        } else {
            grid_avail_w
        };

        // 水平列虚拟化区间（表头与数据行共享同一 `[col_start..col_end]`，200 列宽表每帧仅挂载 ~12 列！）
        let scroll_x = self.sheet_h_scroll_handle.offset().x;
        let scroll_x_pos = (-f32::from(scroll_x)).max(0.0);
        let vis_x_start = (scroll_x_pos - 220.0).max(0.0);
        let vis_x_end = scroll_x_pos + (viewport_w - ROW_NUM_GUTTER_WIDTH).max(240.0) + 220.0;
        let mut col_start = 0usize;
        let mut col_end = col_count;
        let mut left_spacer_w = 0.0f32;
        if col_count > 14 {
            let mut acc_x = 0.0f32;
            let mut found_start = false;
            col_end = col_count;
            for (ci, &cw) in col_px_widths.iter().enumerate() {
                let col_right = acc_x + cw;
                if !found_start && col_right >= vis_x_start {
                    col_start = ci;
                    left_spacer_w = acc_x;
                    found_start = true;
                }
                if found_start && acc_x > vis_x_end {
                    col_end = ci;
                    break;
                }
                acc_x = col_right;
            }
            if !found_start {
                col_start = col_count;
                col_end = col_count;
            }
        }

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
        let row_hi_tint: Hsla = if pal.is_dark {
            rgba(0x38BDF822).into()
        } else {
            rgba(0x0284C717).into()
        };
        let col_hi_tint: Hsla = if pal.is_dark {
            rgba(0x38BDF81C).into()
        } else {
            rgba(0x0284C712).into()
        };
        let crosshair_hi_tint: Hsla = if pal.is_dark {
            rgba(0x38BDF838).into()
        } else {
            rgba(0x0284C726).into()
        };
        let hi_row = self.highlighted_sheet_row;
        let hi_col = self.highlighted_sheet_col;

        let header_cells: Vec<AnyElement> = (col_start..col_end)
            .map(|c_idx| {
                let col = &cols[c_idx];
                let col_w = col_px_widths[c_idx];
                let col_name_dbl = col.name.clone();
                let col_for_filter = col.name.clone();
                let col_for_sort = col.name.clone();
                let col_for_sens = col.name.clone();
                let col_for_resize = col.name.clone();
                let tbl_for_sens = focused_tbl.clone();

                let is_profiled = profiled_col_name == Some(col.name.as_str());
                let is_col_hi = hi_col == Some(c_idx);
                let is_hdr_active = is_profiled || is_col_hi;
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
                    .when(is_hdr_active, |d| d.bg(pal.accent_soft))
                    .when(!is_hdr_active, |d| d.hover(|s| s.bg(pal.surface_hover)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.0))
                    .when(is_hdr_active, |d| {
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
                    // 单击选中并高亮整列（再次点击取消）；Alt/⌥+单击一键入词 @列名；双击展开右侧列分布透视舱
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
                                this.highlighted_sheet_col = Some(c_idx);
                                this.request_column_profile(col_name_dbl.clone(), cx);
                            } else {
                                this.highlighted_sheet_col = if this.highlighted_sheet_col == Some(c_idx) {
                                    None
                                } else {
                                    Some(c_idx)
                                };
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
                                        this.sheet_cached_col_widths_epoch = 0;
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

        // ===== 64 位逻辑行视口 + 2D 瓦片按需投影取数（千万行×200列 零卡顿零断流）=====
        let row_h_px = f32::from(ts.row_height).max(20.0);
        let viewport_h = if f32::from(vp_bounds.size.height) > 40.0 {
            f32::from(vp_bounds.size.height)
        } else {
            (f32::from(window.viewport_size().height) - 140.0).max(480.0)
        };
        let max_top_row = self.sheet_max_top_row(total_rows_u64, row_h_px);
        let top_row = self.sheet_viewport_top_row.min(max_top_row);
        let sub_px = if top_row >= max_top_row {
            0.0
        } else {
            self.sheet_viewport_sub_px.clamp(0.0, row_h_px - 0.1)
        };
        let visible_slots = ((viewport_h / row_h_px).ceil() as u64).max(1) + 2;
        let vis_end_data = top_row.saturating_add(visible_slots).min(total_rows_u64);
        let vis_end_all = top_row
            .saturating_add(visible_slots)
            .min(total_rows_u64.saturating_add(BOTTOM_OVERSCROLL_ROWS as u64));

        if !is_live_filtering && top_row < vis_end_data && col_start < col_end {
            self.ensure_visible_tiles_loaded(
                top_row,
                vis_end_data,
                col_start,
                col_end,
                total_rows_u64,
                cx,
            );
        }

        let sel_rect = self.normalized_selection_rect();
        let copied_flash = self.copied_flash_cell;
        let view_for_cells = cx.entity();

        let rendered_rows: Vec<AnyElement> = (top_row..vis_end_all)
            .map(|global_r_u64| {
                if global_r_u64 >= total_rows_u64 {
                    return div().h(ts.row_height).w_full().into_any_element();
                }
                let global_r = global_r_u64 as usize;
                let is_row_hi = hi_row == Some(global_r_u64);
                let zebra_bg = if is_row_hi {
                    row_hi_tint
                } else if global_r_u64 % 2 == 1 {
                    if pal.is_dark {
                        rgba(0xFFFFFF04).into()
                    } else {
                        rgba(0x0F172A04).into()
                    }
                } else {
                    pal.surface
                };

                let visible_cells = (col_start..col_end).map(|c_idx| {
                    let col = &cols[c_idx];
                    let w = widths_for_list[c_idx];
                    let cell_state = if let Some(ref lf) = self.live_filter {
                        lf.rows
                            .get(global_r_u64 as usize)
                            .map(|row| row.get(c_idx).cloned().flatten())
                    } else {
                        self.get_cached_cell(global_r_u64, c_idx, col_count)
                    };
                    let is_loading_row = cell_state.is_none();
                    let val_opt = cell_state.flatten();
                    let in_sel = sel_rect.is_some_and(|(r1, r2, c1, c2)| {
                        global_r >= r1 && global_r <= r2 && c_idx >= c1 && c_idx <= c2
                    });
                    let is_col_hi = hi_col == Some(c_idx);
                    let just_copied = copied_flash == Some((global_r, c_idx));
                    let copy_val = val_opt.clone().unwrap_or_default();
                    let ctx_val = val_opt.clone();
                    let col_ctx_name = col.name.clone();
                    let vc = view_for_cells.clone();

                    div()
                        .id(("vcell", global_r.wrapping_mul(4096).wrapping_add(c_idx)))
                        .w(px(w))
                        .h_full()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .border_r_1()
                        .border_color(if is_col_hi {
                            pal.accent_border
                        } else {
                            pal.hairline
                        })
                        .when(just_copied, |d| {
                            d.bg(pal.accent_soft).border_1().border_color(pal.accent)
                        })
                        .when(!just_copied && in_sel, |d| d.bg(pal.accent_soft))
                        .when(!just_copied && !in_sel && is_row_hi && is_col_hi, |d| {
                            d.bg(crosshair_hi_tint)
                        })
                        .when(!just_copied && !in_sel && !is_row_hi && is_col_hi, |d| {
                            d.bg(col_hi_tint)
                        })
                        .hover(move |s| {
                            s.bg(cell_hover_tint)
                                .border_1()
                                .border_color(pal.accent_border)
                        })
                        .flex()
                        .items_center()
                        .when(col.is_numeric, |d| {
                            d.justify_end().font_features(tabular_nums())
                        })
                        .overflow_hidden()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                if ev.click_count >= 2 {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_val.clone(),
                                    ));
                                    let preview: String = if copy_val.is_empty() {
                                        "空值".into()
                                    } else {
                                        copy_val.chars().take(28).collect()
                                    };
                                    this.flash_copied_cell(global_r, c_idx, cx);
                                    this.show_ephemeral_toast(
                                        format!("已复制：{}", preview),
                                        cx,
                                    );
                                } else if ev.modifiers.shift && this.selection_anchor.is_some() {
                                    this.selection_focus = Some((global_r, c_idx));
                                } else {
                                    this.selection_anchor = Some((global_r, c_idx));
                                    this.selection_focus = Some((global_r, c_idx));
                                }
                                cx.notify();
                            }),
                        )
                        .context_menu(move |menu, _win, _cx| {
                            let v_copy = vc.clone();
                            let txt_copy = ctx_val.clone().unwrap_or_default();
                            let v_eq = vc.clone();
                            let c_eq = col_ctx_name.clone();
                            let val_eq = ctx_val.clone();
                            let v_ne = vc.clone();
                            let c_ne = col_ctx_name.clone();
                            let val_ne = ctx_val.clone();
                            let v_row = vc.clone();

                            menu.item(
                                PopupMenuItem::new("复制单元格")
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            txt_copy.clone(),
                                        ));
                                        v_copy.update(cx, |this, cx| {
                                            this.show_ephemeral_toast("已复制单元格", cx);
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
                                PopupMenuItem::new("按此值筛选 (=)")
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
                                PopupMenuItem::new("排除此值 (!=)")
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
                                .w(px((w * 0.45).clamp(36.0, 96.0)))
                                .h(px(9.0))
                                .rounded(px(4.0))
                                .bg(pal.surface_subtle)
                                .into_any_element()
                        } else if let Some(v) = val_opt {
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
                                .text_color(pal.ink_faint)
                                .child("空")
                                .into_any_element()
                        })
                });

                div()
                    .group("srow")
                    .h(ts.row_height)
                    .w_full()
                    .flex_shrink_0()
                    .bg(zebra_bg)
                    .border_b_1()
                    .border_color(if is_row_hi {
                        pal.accent_border
                    } else {
                        pal.hairline
                    })
                    .when(!is_row_hi, |d| d.hover(move |s| s.bg(row_hover_tint)))
                    .flex()
                    .child(
                        div()
                            .id(("srow-gutter", global_r))
                            .relative()
                            .cursor_pointer()
                            .w(px(ROW_NUM_GUTTER_WIDTH))
                            .h_full()
                            .flex_shrink_0()
                            .px(px(10.0))
                            .bg(if is_row_hi {
                                pal.accent_soft
                            } else {
                                pal.surface_subtle
                            })
                            .border_r_1()
                            .border_color(if is_row_hi {
                                pal.accent_border
                            } else {
                                pal.border
                            })
                            .group_hover("srow", move |s| {
                                s.bg(pal.accent_soft)
                                    .text_color(pal.accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.highlighted_sheet_row =
                                        if this.highlighted_sheet_row == Some(global_r_u64) {
                                            None
                                        } else {
                                            Some(global_r_u64)
                                        };
                                    cx.notify();
                                }),
                            )
                            .when(is_row_hi, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .bottom_0()
                                        .w(px(2.5))
                                        .bg(pal.accent),
                                )
                            })
                            .flex()
                            .items_center()
                            .justify_end()
                            .font_family(mono_font_family())
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .when(is_row_hi, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .text_color(if is_row_hi {
                                pal.accent
                            } else {
                                pal.ink_faint
                            })
                            .child((global_r_u64 + 1).to_string()),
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
                                    .when(left_spacer_w > 0.5, |d| {
                                        d.child(div().w(px(left_spacer_w)).flex_shrink_0())
                                    })
                                    .children(visible_cells),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        // 计算 64 位 f64 垂直滚动条滑块几何参数（支持千万~十亿行零精度抖动）
        let vtrack_bounds_for_paint = self.sheet_vtrack_bounds.clone();
        let vp_bounds_for_paint = self.sheet_viewport_bounds.clone();
        let track_h_px = {
            let b = *self.sheet_vtrack_bounds.lock();
            if f32::from(b.size.height) > 20.0 {
                f32::from(b.size.height)
            } else {
                viewport_h
            }
        };
        let total_with_over_f64 = (total_rows_u64 as f64) + (BOTTOM_OVERSCROLL_ROWS as f64);
        let vis_rows_f64 = (viewport_h / row_h_px) as f64;
        let vthumb_h = if max_top_row == 0 {
            track_h_px
        } else {
            (((vis_rows_f64 / total_with_over_f64.max(1.0)).clamp(0.025, 1.0))
                * (track_h_px as f64))
                .max(28.0)
                .min(track_h_px as f64) as f32
        };
        let vthumb_travel = (track_h_px - vthumb_h).max(0.0);
        let scroll_ratio_f64 = if max_top_row == 0 {
            0.0
        } else {
            ((top_row as f64 + (sub_px as f64) / (row_h_px as f64)) / (max_top_row as f64))
                .clamp(0.0, 1.0)
        };
        let vthumb_top = (scroll_ratio_f64 * (vthumb_travel as f64)) as f32;
        let is_vdragging = self.sheet_vscroll_dragging.is_some();
        let thumb_color = if is_vdragging {
            pal.accent
        } else if pal.is_dark {
            rgba(0x94A3B866).into()
        } else {
            rgba(0x47556955).into()
        };
        let thumb_hover_color: Hsla = if pal.is_dark {
            rgba(0xCBD5E199).into()
        } else {
            rgba(0x33415588).into()
        };

        div()
            .id("sheet-viewport-root")
            .size_full()
            .relative()
            .bg(pal.surface)
            .flex()
            .flex_col()
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let delta = ev.delta.pixel_delta(ts.row_height);
                if delta.y.abs() > px(0.05) {
                    this.scroll_sheet_by_delta_y(f32::from(delta.y), row_h_px, total_rows_u64, cx);
                }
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
                    .child({
                        let spotlight_active = self.sheet_search_open
                            || self.column_spotlight_open
                            || self.live_filter.is_some()
                            || page.global_search_query.is_some();
                        div()
                            .id("sheet-corner-col-spotlight")
                            .cursor_pointer()
                            .w(px(ROW_NUM_GUTTER_WIDTH))
                            .h_full()
                            .flex_shrink_0()
                            .px(px(9.0))
                            .border_r_1()
                            .border_color(pal.border)
                            .when(spotlight_active, |d| d.bg(pal.accent_soft))
                            .hover(|s| s.bg(pal.accent_soft).text_color(pal.accent))
                            .tooltip(|window, cx| {
                                let tip = if cfg!(target_os = "macos") {
                                    "全表筛选与列定位 · 回车执行筛选，或切换定位列 (⌘F)"
                                } else {
                                    "全表筛选与列定位 · 回车执行筛选，或切换定位列 (Ctrl+F)"
                                };
                                Tooltip::new(tip).build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                if this.sheet_search_open || this.column_spotlight_open {
                                    this.close_sheet_search(cx);
                                } else {
                                    this.open_sheet_search(win, cx);
                                }
                            }))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(4.0))
                            .font_family(mono_font_family())
                            .text_size(ts.micro)
                            .text_color(if spotlight_active {
                                pal.accent
                            } else {
                                pal.ink_faint
                            })
                            .child(vec_icon(
                                IconName::Search,
                                9.5,
                                if spotlight_active {
                                    pal.accent
                                } else {
                                    pal.ink_faint
                                },
                            ))
                            .child("#")
                    })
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
                                    .when(left_spacer_w > 0.5, |d| {
                                        d.child(div().w(px(left_spacer_w)).flex_shrink_0())
                                    })
                                    .children(header_cells),
                            ),
                    ),
            )
            // 2. 64 位逻辑行虚拟视口主体（仅挂载屏幕内 ~30 行 × 可视列，彻底根治千万行 f32 溢出闪烁）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pr(sb_size)
                    .pb(sb_size)
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(
                                canvas(
                                    move |bounds, _win, _cx| {
                                        *vp_bounds_for_paint.lock() = bounds;
                                    },
                                    move |_bounds, _pre, _win, _cx| {},
                                )
                                .size_full(),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .mt(px(-sub_px))
                            .flex()
                            .flex_col()
                            .children(rendered_rows),
                    )
                    // 科幻光学放大镜聚焦动效：在流式筛选第 1 行抵达瞬间于首行触发，820ms 自动消隐、零永久高亮
                    .when(self.first_row_fx_active && total_rows_u64 > 0, |body| {
                        body.child(self.render_first_row_scifi_magnifier_overlay(row_h_px, pal))
                    })
                    // 流式筛选空表扫描雷达 / 零命中提示层
                    .when_some(
                        self.live_filter
                            .as_ref()
                            .filter(|lf| lf.rows.is_empty()),
                        |body, lf| body.child(self.render_live_filter_empty_stage(lf, pal, cx)),
                    )
                    // 流式筛选持续扫描中（已有命中行）的右下角微光进度胶囊
                    .when_some(
                        self.live_filter
                            .as_ref()
                            .filter(|lf| lf.scanning && !lf.rows.is_empty()),
                        |body, lf| {
                            let cyan: Hsla = rgb(0x38BDF8).into();
                            let elapsed_s = (lf.elapsed_ms as f32) / 1000.0;
                            let matched_n = lf.total_matched;
                            body.child(
                                div()
                                    .absolute()
                                    .right(px(18.0))
                                    .bottom(px(14.0))
                                    .px(px(11.0))
                                    .py(px(5.5))
                                    .rounded_full()
                                    .bg(pal.glass_panel)
                                    .border_1()
                                    .border_color(cyan.opacity(0.55))
                                    .shadow(pal.glass_panel_shadow(Some(cyan)))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(div().size(px(6.5)).rounded_full().bg(cyan))
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_primary)
                                            .child(format!(
                                                "流式检索中 · 已命中 {} · {:.1}s",
                                                format_cn_rows(matched_n),
                                                elapsed_s
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("live-filter-stop-hud-btn")
                                            .cursor_pointer()
                                            .px(px(7.5))
                                            .py(px(1.5))
                                            .rounded_full()
                                            .bg(pal.cinnabar_soft)
                                            .hover(|s| {
                                                s.bg(pal.cinnabar_danger)
                                                    .text_color(pal.cinnabar_fg)
                                            })
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.cinnabar_danger)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.stop_live_global_filter_keep_rows(cx);
                                            }))
                                            .child("停止"),
                                    ),
                            )
                        },
                    ),
            )
            // 3. 右上角表头衔接块 + 64 位 f64 精密垂直滚动条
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
                    .id("sheet-vscroll-track")
                    .absolute()
                    .top(ts.header_height)
                    .right_0()
                    .bottom(sb_size)
                    .w(sb_size)
                    .bg(pal.surface_subtle)
                    .border_l_1()
                    .border_color(pal.hairline)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let track = *this.sheet_vtrack_bounds.lock();
                            let rel_y = f32::from(ev.position.y) - f32::from(track.origin.y);
                            if rel_y >= vthumb_top && rel_y <= vthumb_top + vthumb_h {
                                this.sheet_vscroll_dragging = Some(rel_y - vthumb_top);
                            } else {
                                let center_grab = vthumb_h * 0.5;
                                this.sheet_vscroll_dragging = Some(center_grab);
                                this.drag_sheet_vscroll_to_mouse_y(
                                    f32::from(ev.position.y),
                                    center_grab,
                                    cx,
                                );
                            }
                            cx.notify();
                        }),
                    )
                    .child(
                        div().absolute().inset_0().child(
                            canvas(
                                move |bounds, _win, _cx| {
                                    *vtrack_bounds_for_paint.lock() = bounds;
                                },
                                move |_bounds, _pre, _win, _cx| {},
                            )
                            .size_full(),
                        ),
                    )
                    .when(max_top_row > 0, |d| {
                        d.child(
                            div()
                                .id("sheet-vscroll-thumb")
                                .absolute()
                                .left(px(3.0))
                                .right(px(3.0))
                                .top(px(vthumb_top))
                                .h(px(vthumb_h))
                                .rounded(px(4.0))
                                .bg(thumb_color)
                                .hover(move |s| s.bg(thumb_hover_color))
                                .cursor_pointer(),
                        )
                    }),
            )
            // 3b. 拖拽千万行滑块时的实时行号指示胶囊（120 FPS 跟手，松手瞬间加载落点）
            .when(is_vdragging && total_rows_u64 > 0, |d| {
                let badge_top = (f32::from(ts.header_height) + vthumb_top).clamp(
                    f32::from(ts.header_height) + 4.0,
                    f32::from(ts.header_height) + track_h_px - 32.0,
                );
                d.child(
                    div()
                        .absolute()
                        .top(px(badge_top))
                        .right(sb_size + px(10.0))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(7.0))
                        .bg(pal.surface_elevated)
                        .border_1()
                        .border_color(pal.accent_border)
                        .shadow_md()
                        .font_family(mono_font_family())
                        .font_features(tabular_nums())
                        .text_size(ts.micro)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .child(format!("第 {} 行", top_row + 1)),
                )
            })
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
                        .h(px(184.0))
                        .p(px(12.0))
                        .rounded(px(12.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .child(
                            BarChart::new(buckets)
                                .id("num-hist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(accent.opacity(0.24), 0.0),
                                        linear_color_stop(accent, 1.0),
                                    ]
                                })
                                .corner_radii(Corners {
                                    top_left: px(5.0),
                                    top_right: px(5.0),
                                    bottom_left: px(0.0),
                                    bottom_right: px(0.0),
                                })
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .value_tick_format(|v| Self::fmt_stat(v))
                                .grid(true)
                                .grid_dashed(true)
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
                        .h(px(184.0))
                        .p(px(12.0))
                        .rounded(px(12.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .child(
                            BarChart::new(buckets.clone())
                                .id("temporal-dist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(pulse.opacity(0.24), 0.0),
                                        linear_color_stop(pulse, 1.0),
                                    ]
                                })
                                .corner_radii(Corners {
                                    top_left: px(5.0),
                                    top_right: px(5.0),
                                    bottom_left: px(0.0),
                                    bottom_right: px(0.0),
                                })
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .value_tick_format(|v| Self::fmt_stat(v))
                                .grid(true)
                                .grid_dashed(true)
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
                            .p(px(14.0))
                            .rounded(px(12.0))
                            .bg(pal.glass_panel_soft)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(
                                div().size(px(132.0)).flex_shrink_0().child(
                                    PieChart::new(pie_slices)
                                        .id("cat-donut-chart")
                                        .appear_key(donut_key)
                                        .inner_radius_ratio(0.64)
                                        .pad_angle(0.04)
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

    /// 极简全中文底部状态栏（体量统计 + 当前活跃筛选/多重排序状态一目了然 + 首行/末行 · 首列/末列 四向快跳）
    fn render_sheet_status_footer(
        &self,
        page: SheetPage,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let live_ref = self.live_filter.as_ref();
        let effective_total_rows = live_ref
            .map(|lf| lf.total_matched)
            .unwrap_or(page.total_rows);
        let total_rows = effective_total_rows as usize;
        let total_cols = page.columns.len();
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
                            // 左下角行数统计 -> 点击直接唤起「筛选行」
                            .child({
                                let rows_lit = self.sheet_search_open || has_global_filter;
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
                                        if this.sheet_search_open {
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
                            // 左下角列数统计 -> 点击直接唤起「定位列」
                            .child({
                                let cols_lit = self.column_spotlight_open
                                    || self.highlighted_sheet_col.is_some();
                                div()
                                    .id("footer-col-count-jump-btn")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(4.5))
                                    .bg(if self.column_spotlight_open {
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
                                                this.sheet_search_open = false;
                                                this.column_spotlight_open = false;
                                                this.cancel_live_global_filter(cx);
                                                this.sheet_search_input.update(cx, |inp, cx| {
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
                                    this.sheet_h_scroll_handle.set_offset(point(px(0.0), px(0.0)));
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
                                    let max_x = this.sheet_h_scroll_handle.max_offset().x;
                                    this.sheet_h_scroll_handle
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
