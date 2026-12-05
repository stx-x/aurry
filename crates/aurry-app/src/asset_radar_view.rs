//! 涉密治理中心 · 高性能虚拟化「库表密级雷达」（`uniform_list` 视口级渲染 + 0ms 乐观密级切换 + `LatestTask` 防堆积扫描）

use std::ops::Range;
use std::sync::Arc;

use aurry_proto::{SensitivityLevel, TableRef, WorkbenchAction};
use aurry_storage::cn_format::matches_pinyin_query;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 异步刷新涉密治理中心「库表密级雷达」（LatestTask 去重防堆积，仅做轻量列扫描不拖慢 UI）
    pub(crate) fn refresh_asset_radar(&mut self, cx: &mut Context<Self>) {
        self.control.asset_radar_scanning = true;
        cx.notify();
        let kernel = self.kernel.clone();
        let gen_id = self.tasks.asset_radar_slot.begin().generation;
        let task = cx.spawn(async move |this, cx| {
            let items_opt = kernel
                .call(|guard| guard.scan_asset_classification().ok())
                .await
                .ok()
                .flatten();
            let _ = this.update(cx, |this, cx| {
                if !this.tasks.asset_radar_slot.is_current(gen_id) {
                    return;
                }
                this.tasks.asset_radar_slot.finish(gen_id);
                this.control.asset_radar_scanning = false;
                if let Some(items) = items_opt {
                    this.control.asset_radar_items = Arc::new(items);
                }
                cx.notify();
            });
        });
        self.tasks.asset_radar_slot.attach(gen_id, task);
    }

    /// 懒加载「脱敏实测沙盘」实体字典（仅切入沙盘子页或抽样时触发，绝不拖累密级雷达）
    pub(crate) fn refresh_simulator_entities(&mut self, cx: &mut Context<Self>) {
        let kernel = self.kernel.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(ents) = kernel
                .call(|guard| guard.collect_secret_entity_values(500))
                .await
            {
                let _ = this.update(cx, |this, cx| {
                    this.control.airlock_sim_entities = ents;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 雷达页点击密级按钮：0ms 原地乐观更新并异步落盘，彻底消除点击后整库重扫卡顿与竞态
    pub(crate) fn set_asset_radar_column_sensitivity(
        &mut self,
        table: TableRef,
        column: String,
        level: SensitivityLevel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = Arc::make_mut(&mut self.control.asset_radar_items);
        if let Some(item) = items
            .iter_mut()
            .find(|it| it.table_ref == table && it.column_name == column)
        {
            item.sensitivity = level;
            item.is_user_override = true;
            item.reason_cn = "人工手动标定".to_string();
        }
        // 同步刷新左侧边栏列缓存中的涉密锁标
        if let Some(cols) = self.sheet.sidebar.columns_cache.get_mut(&table)
            && let Some(c) = cols.iter_mut().find(|c| c.name == column)
        {
            c.sensitivity = level;
        }
        cx.notify();
        self.apply_action(
            WorkbenchAction::SetColumnSensitivity {
                table,
                column,
                level,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 涉密治理 Subtab 2：全库字段密级雷达（真 `uniform_list` 虚拟滚动 + 零深拷贝索引过滤）
    pub(crate) fn render_security_asset_radar_subtab(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = self
            .control
            .asset_radar_search_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let query_lower = query.to_lowercase();
        let all_items = self.control.asset_radar_items.clone();
        let scanning = self.control.asset_radar_scanning;

        let mut secret_n = 0usize;
        let mut sens_n = 0usize;
        let mut pub_n = 0usize;
        let mut matched_indices: Vec<usize> = Vec::with_capacity(all_items.len());
        for (idx, it) in all_items.iter().enumerate() {
            match it.sensitivity {
                SensitivityLevel::Secret => secret_n += 1,
                SensitivityLevel::Sensitive => sens_n += 1,
                SensitivityLevel::Public => pub_n += 1,
            }
            if query_lower.is_empty()
                || matches_pinyin_query(&it.table_ref.name, "", "", &query_lower)
                || matches_pinyin_query(&it.column_name, "", "", &query_lower)
                || it.reason_cn.to_lowercase().contains(&query_lower)
            {
                matched_indices.push(idx);
            }
        }
        let total_cols = all_items.len();
        let filtered_len = matched_indices.len();
        let matched_arc = Arc::new(matched_indices);

        Self::glass_pane(None, pal)
            // 顶部统计与搜索工具条
            .child(
                div()
                    .px(px(22.0))
                    .py(px(16.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .font_features(tabular_nums())
                            .child(
                                div()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.cinnabar_soft)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.cinnabar_danger)
                                    .child(format!("涉密 {} 列", secret_n)),
                            )
                            .child(
                                div()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.amber_soft)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.amber_warn)
                                    .child(format!("敏感 {} 列", sens_n)),
                            )
                            .child(
                                div()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .text_size(px(11.0))
                                    .text_color(pal.ink_muted)
                                    .child(format!("公开 {} 列", pub_n)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div().w(px(250.0)).child(render_precision_search_box(
                                    "radar-search",
                                    &self.control.asset_radar_search_input,
                                    pal.accent,
                                    if query.is_empty() {
                                        None
                                    } else {
                                        Some(format!("{}/{}", filtered_len, total_cols))
                                    },
                                    pal,
                                    ts,
                                    cx,
                                )),
                            )
                            .child(
                                div()
                                    .id("radar-rescan-btn")
                                    .cursor_pointer()
                                    .h(px(33.0))
                                    .px(px(12.5))
                                    .rounded(px(9.5))
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .hover(|s| s.border_color(pal.accent_border))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_asset_radar(cx);
                                    }))
                                    .child(vec_icon(IconName::RefreshCw, 12.0, pal.accent))
                                    .child(if scanning { "扫描中…" } else { "重新扫描" }),
                            ),
                    ),
            )
            // 列头
            .child(
                div()
                    .px(px(22.0))
                    .py(px(9.5))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_faint)
                    .child(div().w(px(220.0)).child("字段 · 所属表"))
                    .child(div().flex_1().child("判定依据"))
                    .child(div().w(px(164.0)).child("脱敏样本"))
                    .child(div().w(px(150.0)).child("密级控制")),
            )
            // 真虚拟化扫描清单（仅渲染视口内 ~9 行，万列保持 120 FPS）
            .child(if filtered_len == 0 {
                div()
                    .p(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(ts.caption)
                    .text_color(pal.ink_faint)
                    .child(if scanning {
                        "正在后台扫描全库字段密级…"
                    } else if total_cols == 0 {
                        "当前工作台暂无数据表。导入数据或载入示例数据集后，此处将自动透视每一列的识别依据。"
                    } else {
                        "未匹配到符合筛选条件的字段"
                    })
                    .into_any_element()
            } else {
                let items_ref = all_items.clone();
                let indices_ref = matched_arc.clone();
                div()
                    .relative()
                    .w_full()
                    .h(px((filtered_len as f32 * 56.0).clamp(112.0, 480.0)))
                    .child(
                        uniform_list(
                            "radar-virtual-rows",
                            filtered_len,
                            cx.processor(move |_this, range: Range<usize>, _win, cx| {
                                let levels = [
                                    (
                                        SensitivityLevel::Public,
                                        "公开",
                                        pal.ink_secondary,
                                        pal.surface_hover,
                                    ),
                                    (
                                        SensitivityLevel::Sensitive,
                                        "敏感",
                                        pal.amber_warn,
                                        pal.amber_soft,
                                    ),
                                    (
                                        SensitivityLevel::Secret,
                                        "涉密",
                                        pal.cinnabar_danger,
                                        pal.cinnabar_soft,
                                    ),
                                ];
                                range
                                    .filter_map(|row_i| {
                                        let orig_idx = *indices_ref.get(row_i)?;
                                        let item = items_ref.get(orig_idx)?;
                                        Some(
                                            div()
                                                .id(("radar-row", orig_idx))
                                                .w_full()
                                                .h(px(56.0))
                                                .px(px(22.0))
                                                .when(row_i > 0, |d| {
                                                    d.border_t_1().border_color(pal.hairline)
                                                })
                                                .hover(|s| s.bg(pal.surface_hover.opacity(0.40)))
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(
                                                    div()
                                                        .w(px(220.0))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(2.0))
                                                        .child(
                                                            div()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_size(ts.body)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.ink_primary)
                                                                .child(item.column_name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_size(px(10.5))
                                                                .text_color(pal.ink_faint)
                                                                .child(format!(
                                                                    "{} · {}",
                                                                    item.table_ref.name,
                                                                    item.data_type
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div().flex_1().min_w_0().child(
                                                        div()
                                                            .self_start()
                                                            .px(px(8.5))
                                                            .py(px(3.0))
                                                            .rounded_full()
                                                            .bg(if item.is_user_override {
                                                                pal.pulse_soft
                                                            } else if item.sensitivity
                                                                == SensitivityLevel::Secret
                                                            {
                                                                pal.cinnabar_soft
                                                            } else if item.sensitivity
                                                                == SensitivityLevel::Sensitive
                                                            {
                                                                pal.amber_soft
                                                            } else {
                                                                pal.glass_pill
                                                            })
                                                            .text_size(px(10.5))
                                                            .text_color(if item.is_user_override {
                                                                pal.pulse
                                                            } else if item.sensitivity
                                                                == SensitivityLevel::Secret
                                                            {
                                                                pal.cinnabar_danger
                                                            } else if item.sensitivity
                                                                == SensitivityLevel::Sensitive
                                                            {
                                                                pal.amber_warn
                                                            } else {
                                                                pal.ink_muted
                                                            })
                                                            .child(item.reason_cn.clone()),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(164.0))
                                                        .flex_shrink_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .font_family(mono_font_family())
                                                        .text_size(px(11.0))
                                                        .text_color(pal.ink_muted)
                                                        .child(if item.sample_preview.is_empty() {
                                                            "—".to_string()
                                                        } else {
                                                            item.sample_preview.clone()
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(150.0))
                                                        .flex_shrink_0()
                                                        .p(px(2.5))
                                                        .rounded_full()
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.glass_border)
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(2.0))
                                                        .children(levels.into_iter().map(
                                                            |(lvl, lbl, fg, bg)| {
                                                                let active =
                                                                    item.sensitivity == lvl;
                                                                let tref = item.table_ref.clone();
                                                                let cname =
                                                                    item.column_name.clone();
                                                                div()
                                                                    .id((
                                                                        SharedString::from(format!(
                                                                            "radar-lvl-{}-{}",
                                                                            orig_idx,
                                                                            lvl.label_cn()
                                                                        )),
                                                                        orig_idx,
                                                                    ))
                                                                    .cursor_pointer()
                                                                    .flex_1()
                                                                    .py(px(3.5))
                                                                    .rounded_full()
                                                                    .bg(if active {
                                                                        bg
                                                                    } else {
                                                                        Hsla::transparent_black()
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .text_size(px(10.5))
                                                                    .font_weight(if active {
                                                                        FontWeight::SEMIBOLD
                                                                    } else {
                                                                        FontWeight::NORMAL
                                                                    })
                                                                    .text_color(if active {
                                                                        fg
                                                                    } else {
                                                                        pal.ink_faint
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, win, cx| {
                                                                            this.set_asset_radar_column_sensitivity(
                                                                                tref.clone(),
                                                                                cname.clone(),
                                                                                lvl,
                                                                                win,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(lbl)
                                                            },
                                                        )),
                                                ),
                                        )
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.control.asset_radar_scroll_handle)
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.control.asset_radar_scroll_handle))
                    .into_any_element()
            })
    }
}
