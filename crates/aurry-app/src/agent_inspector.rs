//! 智能助手右侧全息视界舱：上下文透镜、过程产物与原生 GPU 图表、涉密气闸差异对比。
//!
//! 从 `agent_view.rs` 拆出，独立承载右侧检查器、影子草稿审核条、柱状/面积图与出境报文对比。

use aurry_agent::build_context_lens_snapshot;
use aurry_proto::{
    AgentChartKind, AgentChartSpec, ChartDataPoint, SecurityPosture, SpatialStage,
    WorkbenchAction, format_token_count_short,
};
use aurry_storage::cn_format::{format_cn_rows, format_cn_table_rows, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{AreaChart, BarChart};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::{
    AgentArtifact, AgentExecutionStep, AgentRightTab, AgentTurnRecord, ArtifactChartMode,
    build_turn_repro_script, format_table_tsv, render_editorial_markdown,
};
use crate::airlock_diff_view::render_airlock_diff_view;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    mono_font_family, render_precision_search_box, resolve_editor_font_family,
    security_posture_visual, tabular_nums, vec_icon,
};
use crate::workspace::{AurryWorkspace, ControlSection};

impl AurryWorkspace {
    /// 右侧悬浮毛玻璃「全息视界舱」（独立圆角玻璃舱体 · 顶部光谱高光 · 极简发光下划线导航）
    pub(crate) fn render_holographic_right_stage(
        &self,
        selected_turn: Option<AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_tab = self.agent.agent_right_tab;
        let has_artifact = selected_turn.as_ref().is_some_and(|t| {
            !t.execution_steps.is_empty() || t.artifact.is_some() || t.chart.is_some()
        });
        let has_airlock_hits = selected_turn.as_ref().is_some_and(|t| {
            t.airlock_diff
                .as_ref()
                .is_some_and(|d| d.fpe_count + d.entity_count > 0)
        });

        let active_glow = match active_tab {
            AgentRightTab::ContextLens => pal.accent,
            AgentRightTab::Artifacts => pal.pulse,
            AgentRightTab::AirlockDiff => pal.jade_ok,
        };

        let tabs = [
            (AgentRightTab::ContextLens, "AI 视界", IconName::Eye, false, pal.accent),
            (
                AgentRightTab::Artifacts,
                "过程与产物",
                IconName::ChartColumn,
                has_artifact,
                pal.pulse,
            ),
            (
                AgentRightTab::AirlockDiff,
                "脱敏对照",
                IconName::ShieldCheck,
                has_airlock_hits,
                pal.jade_ok,
            ),
        ];

        div()
            .size_full()
            .pt(px(12.0))
            .pr(px(14.0))
            .pb(px(14.0))
            .pl(px(6.0))
            .child(
                div()
                    .size_full()
                    .relative()
                    .rounded(px(16.0))
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(active_glow)))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    // 顶部 1.5px 光谱微光高光丝
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(24.0))
                            .right(px(24.0))
                            .h(px(1.5))
                            .rounded_full()
                            .bg(active_glow.opacity(0.60)),
                    )
                    // 顶部大气无框发光下划线三段导航
                    .child(
                        div()
                            .h(px(46.0))
                            .px(px(18.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_stretch()
                            .gap(px(22.0))
                            .children(tabs.into_iter().map(
                                |(tab, label, icon, has_dot, tab_col)| {
                                    let is_on = tab == active_tab;
                                    div()
                                        .id(("holo-tab", tab as usize))
                                        .cursor_pointer()
                                        .relative()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.5))
                                        .text_size(ts.caption)
                                        .font_weight(if is_on {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_on {
                                            pal.ink_primary
                                        } else {
                                            pal.ink_muted
                                        })
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.agent.agent_right_tab = tab;
                                            cx.notify();
                                        }))
                                        .child(vec_icon(
                                            icon,
                                            13.0,
                                            if is_on { tab_col } else { pal.ink_muted },
                                        ))
                                        .child(label)
                                        .when(has_dot, |d| {
                                            d.child(
                                                div()
                                                    .size(px(5.0))
                                                    .rounded_full()
                                                    .bg(tab_col),
                                            )
                                        })
                                        // 激活态底部 2px 光谱下划线
                                        .when(is_on, |d| {
                                            d.child(
                                                div()
                                                    .absolute()
                                                    .bottom_0()
                                                    .left_0()
                                                    .right_0()
                                                    .h(px(2.0))
                                                    .rounded_full()
                                                    .bg(tab_col),
                                            )
                                        })
                                },
                            )),
                    )
                    // 宽敞通透滚动体
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .px(px(20.0))
                            .pt(px(18.0))
                            .pb(px(136.0))
                            .child(match active_tab {
                                AgentRightTab::ContextLens => self
                                    .render_context_lens_tab(selected_turn.as_ref(), pal, ts, cx)
                                    .into_any_element(),
                                AgentRightTab::Artifacts => self
                                    .render_artifacts_and_charts_tab(
                                        selected_turn.as_ref(),
                                        pal,
                                        ts,
                                        cx,
                                    )
                                    .into_any_element(),
                                AgentRightTab::AirlockDiff => self
                                    .render_turn_airlock_diff_tab(
                                        selected_turn.as_ref(),
                                        pal,
                                        ts,
                                        cx,
                                    )
                                    .into_any_element(),
                            }),
                    ),
            )
    }

    /// 视界舱 Tab 1：「AI 视界」— 大气开放式遥测仪表 + 精工搜索仪 + 无框表视野微拨片清单
    fn render_context_lens_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focus = self.build_focus_context();
        let live_lens = build_context_lens_snapshot(&self.snapshot, &focus);
        let token_budget = live_lens.token_budget.max(1);
        let ratio = (live_lens.estimated_prompt_tokens as f32 / token_budget as f32).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as usize;
        let bar_col = if ratio > 0.85 {
            pal.cinnabar_danger
        } else if ratio > 0.60 {
            pal.amber_warn
        } else {
            pal.accent
        };

        let search_q = self.agent.agent_lens_search_input.read(cx).value().to_string();
        let total_cards = self.snapshot.folio_cards.len();
        let filtered_cards: Vec<_> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| {
                if search_q.trim().is_empty() {
                    true
                } else {
                    matches_pinyin_query(&c.table_ref.name, "", "", search_q.trim())
                        || c.table_ref
                            .schema
                            .to_lowercase()
                            .contains(&search_q.trim().to_lowercase())
                }
            })
            .collect();
        let filtered_len = filtered_cards.len();

        let focused_tbl_key = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.qualified_sql());
        let llm_cfg = &self.snapshot.settings.llm_config;

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // 1. 极简太空遥测仪（零层叠灰框，直接用留白与细丝呈现核心指标）
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // 上行：Token 占用主遥测
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.5))
                                            .child(div().size(px(5.5)).rounded_full().bg(bar_col))
                                            .child(
                                                div()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child("上下文感知负载"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(bar_col)
                                            .child(format!(
                                                "{} / {} ({}%)",
                                                format_token_count_short(
                                                    live_lens.estimated_prompt_tokens
                                                ),
                                                format_token_count_short(token_budget),
                                                pct
                                            )),
                                    ),
                            )
                            // 3.5px 发光细丝光束条
                            .child(
                                div()
                                    .w_full()
                                    .h(px(3.5))
                                    .rounded_full()
                                    .bg(pal.hairline)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ratio.max(0.03)))
                                            .rounded_full()
                                            .bg(bar_col),
                                    ),
                            ),
                    )
                    // 中行：无框三列开放遥测数字（仅用 1px 细丝分隔）
                    .child(
                        div()
                            .w_full()
                            .py(px(10.0))
                            .border_t_1()
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .child(self.render_lens_open_stat(
                                "已授权可见表",
                                format!("{} / {}", live_lens.visible_tables.len(), total_cards),
                                pal.accent,
                                true,
                                pal,
                            ))
                            .child(self.render_lens_open_stat(
                                "业务口径记忆",
                                format!("{} 条", live_lens.injected_memories.len()),
                                pal.pulse,
                                true,
                                pal,
                            ))
                            .child(self.render_lens_open_stat(
                                "涉密武装防线",
                                format!(
                                    "{} 列 · {} 词",
                                    live_lens.armed_secret_columns, live_lens.armed_secret_terms
                                ),
                                pal.jade_ok,
                                false,
                                pal,
                            )),
                    )
                    // 下行：当前策略与焦点行
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .when_some(live_lens.focused_table.clone(), |d, t| {
                                d.child(
                                    div()
                                        .px(px(8.5))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .child(match &live_lens.focused_column {
                                            Some(c) => format!("焦点：{} · [{}]", t, c),
                                            None => format!("焦点：{}", t),
                                        }),
                                )
                            })
                            .child(format!(
                                "{} · {} · {}",
                                llm_cfg.tool_approval_mode.label_cn(),
                                llm_cfg.assistant_style.label_cn(),
                                if llm_cfg.max_steps == 0 {
                                    "不限步数".to_string()
                                } else {
                                    format!("上限 {} 步", llm_cfg.max_steps)
                                }
                            )),
                    ),
            )
            // 2. 交互式开放数据表清单（精工毛玻璃搜索仪 + 宽敞优雅微拨片行）
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("视野表范围"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("lens-select-all")
                                            .cursor_pointer()
                                            .px(px(8.5))
                                            .py(px(3.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.glass_border)
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.agent.ai_excluded_tables.clear();
                                                cx.notify();
                                            }))
                                            .child("全部开放"),
                                    )
                                    .when_some(focused_tbl_key.clone(), |bar, fkey| {
                                        bar.child(
                                            div()
                                                .id("lens-only-focused")
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.85))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.agent.ai_excluded_tables = this
                                                        .snapshot
                                                        .folio_cards
                                                        .iter()
                                                        .map(|c| c.table_ref.qualified_sql())
                                                        .filter(|q| q != &fkey)
                                                        .collect();
                                                    cx.notify();
                                                }))
                                                .child("仅看当前表"),
                                        )
                                    }),
                            ),
                    )
                    .when(total_cards >= 4, |el| {
                        el.child(render_precision_search_box(
                            "lens-search",
                            &self.agent.agent_lens_search_input,
                            pal.accent,
                            if search_q.trim().is_empty() {
                                None
                            } else {
                                Some(format!("{}/{}", filtered_len, total_cards))
                            },
                            pal,
                            ts,
                            cx,
                        ))
                    })
                    .child(
                        div()
                            .max_h(px(320.0))
                            .overflow_y_scrollbar()
                            .rounded(px(12.0))
                            .bg(pal.glass_panel_soft)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .flex_col()
                            .when(filtered_cards.is_empty(), |d| {
                                d.p(px(20.0))
                                    .items_center()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_faint)
                                    .child("当前工作台尚无匹配的数据表")
                            })
                            .children(filtered_cards.into_iter().enumerate().map(|(i, card)| {
                                let qual = card.table_ref.qualified_sql();
                                let is_visible = !self.agent.ai_excluded_tables.contains(&qual);
                                let is_focused = focused_tbl_key.as_deref() == Some(qual.as_str());
                                let secret_n = card.preview_secret.iter().filter(|&&b| b).count();
                                let has_secret = card.has_secret_columns;
                                let toggle_qual = qual.clone();

                                div()
                                    .id(("lens-tbl-row", i))
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(9.5))
                                    .when(i > 0, |d| d.border_t_1().border_color(pal.hairline))
                                    .when(is_focused, |d| d.bg(pal.accent_soft.opacity(0.42)))
                                    .hover(|s| s.bg(pal.surface_hover.opacity(0.65)))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.agent.ai_excluded_tables.remove(&toggle_qual) {
                                            this.agent.ai_excluded_tables.insert(toggle_qual.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(9.0))
                                            // 精密 22×13 微光拨片（优雅替代传统复选框）
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(22.0))
                                                    .h(px(13.0))
                                                    .p(px(1.5))
                                                    .rounded_full()
                                                    .bg(if is_visible {
                                                        pal.accent
                                                    } else {
                                                        pal.border_strong
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .when(is_visible, |sw| sw.justify_end())
                                                    .when(!is_visible, |sw| sw.justify_start())
                                                    .child(
                                                        div()
                                                            .size(px(10.0))
                                                            .rounded_full()
                                                            .bg(if is_visible {
                                                                pal.accent_fg
                                                            } else {
                                                                pal.surface
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(ts.caption)
                                                    .font_weight(if is_focused {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_visible {
                                                        pal.ink_primary
                                                    } else {
                                                        pal.ink_faint
                                                    })
                                                    .child(card.table_ref.name.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .when(has_secret, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .rounded_full()
                                                        .bg(pal.cinnabar_soft)
                                                        .text_size(px(9.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.cinnabar_danger)
                                                        .child(if secret_n > 0 {
                                                            format!("涉密{}列", secret_n)
                                                        } else {
                                                            "涉密".to_string()
                                                        }),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.5))
                                                    .text_color(pal.ink_faint)
                                                    .child(format_cn_table_rows(
                                                        card.row_count,
                                                        card.table_ref.is_view,
                                                    )),
                                            ),
                                    )
                            })),
                    ),
            )
            // 3. 业务口径与涉密护栏直达锚点
            .child(
                div()
                    .pt(px(14.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("已挂载业务口径"),
                            )
                            .child(
                                div()
                                    .id("lens-goto-sec")
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(pal.accent)
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.open_preferences_section(
                                            ControlSection::Security,
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child("涉密护栏治理 →"),
                            ),
                    )
                    .when(live_lens.injected_memories.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.ink_faint)
                                .child("尚未沉淀业务口径，可在「设置 → 智能助手」中添加团队指标定义。"),
                        )
                    })
                    .when(!live_lens.injected_memories.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.5))
                                .children(live_lens.injected_memories.iter().map(|(title, content)| {
                                    div()
                                        .px(px(9.0))
                                        .py(px(3.5))
                                        .rounded_full()
                                        .bg(pal.pulse_soft)
                                        .border_1()
                                        .border_color(pal.pulse_border)
                                        .text_size(px(10.5))
                                        .text_color(pal.pulse)
                                        .child(if title.trim().is_empty() {
                                            content.clone()
                                        } else {
                                            format!("{}：{}", title, content)
                                        })
                                })),
                        )
                    })
                    .when_some(
                        selected_turn.and_then(|t| t.context_lens.as_ref()),
                        |el, captured| {
                            el.child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!(
                                        "本轮实录：注入 {} 表 · 屏蔽 {} 表 · 约 {} Tokens",
                                        captured.visible_tables.len(),
                                        captured.excluded_count,
                                        captured.estimated_prompt_tokens
                                    )),
                            )
                        },
                    ),
            )
    }

    fn render_lens_open_stat(
        &self,
        label: &'static str,
        value: String,
        col: Hsla,
        right_sep: bool,
        pal: InkPalette,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .when(right_sep, |d| {
                d.pr(px(10.0)).mr(px(10.0)).border_r_1().border_color(pal.hairline)
            })
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_faint)
                    .child(label),
            )
            .child(
                div()
                    .font_features(tabular_nums())
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(col)
                    .child(value),
            )
    }

    /// 视界舱 Tab 2：「过程与产物」— 完整可复刻执行轨迹（全部中间步骤 + 单步精看）+ 原生 GPU 图表 + 高亮可复制代码与数据网格
    fn render_artifacts_and_charts_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(turn) = selected_turn else {
            return self.render_artifact_standby_card(pal, ts).into_any_element();
        };
        if turn.execution_steps.is_empty() && turn.artifact.is_none() && turn.chart.is_none() {
            return self.render_artifact_standby_card(pal, ts).into_any_element();
        }

        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let chart_mode = self.agent.agent_chart_mode;
        let turn_id = turn.id;
        let steps = &turn.execution_steps;
        let selected_step_opt = self
            .agent.selected_artifact_step
            .get(&turn_id)
            .copied()
            .flatten()
            .filter(|&idx| idx < steps.len());

        let artifact_n = steps.iter().filter(|s| s.artifact.is_some()).count();
        let chart_n: usize = steps.iter().map(|s| s.charts.len()).sum();
        let full_repro_script = build_turn_repro_script(turn);

        // 若无 execution_steps（兼容极简旧记录），直接回退渲染最新产物与图表
        if steps.is_empty() {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(18.0))
                .when_some(turn.chart.clone(), |el, spec| {
                    el.child(self.render_native_gpu_chart_card(
                        turn_id * 100,
                        spec,
                        chart_mode,
                        pal,
                        ts,
                        cx,
                    ))
                })
                .when_some(turn.artifact.clone(), |el, artifact| {
                    el.child(self.render_single_artifact_block(
                        turn_id * 100,
                        artifact,
                        code_font.clone(),
                        pal,
                        ts,
                        cx,
                    ))
                })
                .into_any_element();
        }

        let mut root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .when_some(self.render_shadow_stage_review_bar("agent", pal, ts, cx), |el, bar| {
                el.child(bar)
            })
            // 1. 顶部可复刻过程总览条 + 一键复制完整复刻脚本
            .child(
                div()
                    .p(px(13.0))
                    .rounded(px(13.0))
                    .bg(pal.glass_panel_soft)
                    .border_1()
                    .border_color(pal.glass_border)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(vec_icon(IconName::GitCommitHorizontal, 13.0, pal.pulse))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(format!(
                                                "共 {} 步执行 · {} 份产物 · {} 张图表",
                                                steps.len(),
                                                artifact_n,
                                                chart_n
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("copy-full-repro", turn_id))
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            full_repro_script.clone(),
                                        ));
                                        this.show_ephemeral_toast(
                                            "已复制本轮完整可复刻脚本（含全部步骤）",
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::Copy, 10.0, pal.accent))
                                    .child("复制全流程脚本"),
                            ),
                    )
                    // 步骤切换胶囊轨（全部过程 | #1 ... | #2 ...）
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.5))
                            .child({
                                let all_on = selected_step_opt.is_none();
                                div()
                                    .id(("step-tab-all", turn_id))
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .border_1()
                                    .when(all_on, |d| {
                                        d.bg(pal.pulse_soft)
                                            .border_color(pal.pulse)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.pulse)
                                    })
                                    .when(!all_on, |d| {
                                        d.bg(pal.glass_pill)
                                            .border_color(pal.glass_border)
                                            .text_color(pal.ink_muted)
                                            .hover(|s| s.text_color(pal.ink_primary))
                                    })
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent.selected_artifact_step.insert(turn_id, None);
                                        cx.notify();
                                    }))
                                    .child(format!("全部过程 ({})", steps.len()))
                            })
                            .children(steps.iter().enumerate().map(|(si, st)| {
                                let is_on = selected_step_opt == Some(si);
                                let dot_col = if st.is_running {
                                    pal.accent
                                } else if !st.ok {
                                    pal.cinnabar_danger
                                } else if !st.charts.is_empty() {
                                    pal.pulse
                                } else {
                                    pal.jade_ok
                                };
                                div()
                                    .id((
                                        SharedString::from(format!("step-pill-{}", turn_id)),
                                        si,
                                    ))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .border_1()
                                    .when(is_on, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_color(pal.accent)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent)
                                    })
                                    .when(!is_on, |d| {
                                        d.bg(pal.glass_pill)
                                            .border_color(pal.glass_border)
                                            .text_color(pal.ink_secondary)
                                            .hover(|s| {
                                                s.border_color(pal.accent_border)
                                                    .text_color(pal.ink_primary)
                                            })
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent.selected_artifact_step.insert(turn_id, Some(si));
                                        cx.notify();
                                    }))
                                    .child(div().size(px(5.0)).rounded_full().bg(dot_col))
                                    .child(format!("#{} {}", st.step_no, st.label))
                            })),
                    ),
            );

        if let Some(si) = selected_step_opt {
            if let Some(step) = steps.get(si) {
                root = root.child(self.render_execution_step_detail(
                    turn_id,
                    si,
                    step,
                    chart_mode,
                    code_font,
                    pal,
                    ts,
                    cx,
                ));
            }
        } else {
            // 「全部过程」完整时间线模式：按执行顺序完整展示每一步的输入脚本、中间图表与结果产物，完全可复刻
            for (si, step) in steps.iter().enumerate() {
                root = root.child(self.render_execution_step_card(
                    turn_id,
                    si,
                    step,
                    chart_mode,
                    code_font.clone(),
                    pal,
                    ts,
                    cx,
                ));
            }
        }

        root.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_execution_step_card(
        &self,
        turn_id: usize,
        step_idx: usize,
        step: &AgentExecutionStep,
        chart_mode: ArtifactChartMode,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let uid = turn_id * 1000 + step_idx + 1;
        let status_col = if step.is_running {
            pal.accent
        } else if step.ok {
            pal.jade_ok
        } else {
            pal.cinnabar_danger
        };
        let is_sql = step.tool_name == "execute_sql"
            || matches!(step.artifact, Some(AgentArtifact::SqlResult { .. }));
        let is_py = matches!(
            step.tool_name.as_str(),
            "run_python_cleaning" | "run_python_workbench"
        ) || matches!(
            step.artifact,
            Some(
                AgentArtifact::PythonCleanResult { .. }
                    | AgentArtifact::PythonWorkbenchResult { .. }
            )
        );

        let step_code: Option<String> = match &step.artifact {
            Some(AgentArtifact::SqlResult { sql, .. }) => Some(sql.clone()),
            Some(AgentArtifact::PythonCleanResult { script, .. }) => Some(script.clone()),
            Some(AgentArtifact::PythonWorkbenchResult { script, .. }) => Some(script.clone()),
            None => step.input_code.clone(),
        };
        let code_lang = if is_sql {
            "sql"
        } else if is_py {
            "python"
        } else {
            "json"
        };

        let step_chart_els: Vec<AnyElement> = step
            .charts
            .iter()
            .enumerate()
            .map(|(ci, spec)| {
                self.render_native_gpu_chart_card(
                    uid * 100 + ci + 1,
                    spec.clone(),
                    chart_mode,
                    pal,
                    ts,
                    cx,
                )
                .into_any_element()
            })
            .collect();

        div()
            .w_full()
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            // 步骤头部：编号 + 工具名 + 风险徽章 + 耗时 + 「精看此步」
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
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
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(status_col.opacity(0.16))
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(status_col)
                                    .child(format!("#{:02}", step.step_no)),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(step.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(pal.glass_pill)
                                    .text_size(px(9.0))
                                    .text_color(pal.ink_faint)
                                    .child(step.risk.tag_cn()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when_some(step.elapsed_ms, |d, ms| {
                                d.child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child(format!("{}ms", ms)),
                                )
                            })
                            .child(
                                div()
                                    .id(("step-focus-btn", uid))
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .hover(|s| s.border_color(pal.accent_border))
                                    .text_size(px(10.0))
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent.selected_artifact_step
                                            .insert(turn_id, Some(step_idx));
                                        cx.notify();
                                    }))
                                    .child("精看此步"),
                            ),
                    ),
            )
            // 步骤说明与可复刻输入脚本
            .child(
                div()
                    .p(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(ts.micro)
                            .line_height(relative(1.55))
                            .text_color(pal.ink_secondary)
                            .child(step.detail.clone()),
                    )
                    .when_some(step_code, |el, code_str| {
                        let code_cp = code_str.clone();
                        let sql_load = code_str.clone();
                        let md_fenced = format!("```{}\n{}\n```", code_lang, code_str);
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!("执行载荷 · {}", step.tool_name)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .when(is_sql, |r| {
                                                    r.child(
                                                        div()
                                                            .id(("step-load-sql", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.accent_soft)
                                                            .border_1()
                                                            .border_color(pal.accent_border)
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.accent)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.load_sql_into_editor_and_open(
                                                                        sql_load.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Play,
                                                                9.5,
                                                                pal.accent,
                                                            ))
                                                            .child("载入复现"),
                                                    )
                                                })
                                                .when(is_py, |r| {
                                                    let py_load = code_cp.clone();
                                                    let py_save = code_cp.clone();
                                                    let py_title = step.label.clone();
                                                    r.child(
                                                        div()
                                                            .id(("step-load-py", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.pulse_soft)
                                                            .border_1()
                                                            .border_color(pal.pulse.opacity(0.6))
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.pulse)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.load_python_into_editor_and_open(
                                                                        py_load.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Play,
                                                                9.5,
                                                                pal.pulse,
                                                            ))
                                                            .child("载入 Python"),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("step-save-recipe", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.jade_soft)
                                                            .border_1()
                                                            .border_color(pal.jade_ok.opacity(0.55))
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.jade_ok)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.save_python_script_as_recipe(
                                                                        &py_title,
                                                                        py_save.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child("存为配方"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(("step-copy-code", uid))
                                                        .cursor_pointer()
                                                        .px(px(8.0))
                                                        .py(px(2.0))
                                                        .rounded_full()
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.glass_border)
                                                        .hover(|s| s.border_color(pal.accent_border))
                                                        .text_size(px(10.0))
                                                        .text_color(pal.ink_secondary)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        code_cp.clone(),
                                                                    ),
                                                                );
                                                                this.show_ephemeral_toast(
                                                                    "已复制该步执行代码",
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("复制"),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(render_editorial_markdown(
                                            ("step-code-md", uid),
                                            &md_fenced,
                                            false,
                                            13.0,
                                            pal,
                                            code_font.clone(),
                                            cx.entity(),
                                        )),
                                ),
                        )
                    })
                    .children(step_chart_els)
                    .when_some(step.artifact.clone(), |el, art| {
                        let extra_meta: Option<(Vec<String>, Vec<(String, u64)>, Vec<String>, Vec<String>)> =
                            match &art {
                                AgentArtifact::PythonWorkbenchResult {
                                    action_summaries,
                                    created_tables,
                                    exported_files,
                                    tainted_secret_columns,
                                    ..
                                } => Some((
                                    action_summaries.clone(),
                                    created_tables.clone(),
                                    exported_files.clone(),
                                    tainted_secret_columns.clone(),
                                )),
                                _ => None,
                            };
                        let (headers, rows, total_rows) = match art {
                            AgentArtifact::SqlResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            }
                            | AgentArtifact::PythonCleanResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            }
                            | AgentArtifact::PythonWorkbenchResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            } => (headers, sample_rows, total_rows),
                        };
                        let el = el.when_some(extra_meta, |d, (acts, tbls, exps, taints)| {
                            if acts.is_empty() && tbls.is_empty() && exps.is_empty() && taints.is_empty() {
                                return d;
                            }
                            d.child(
                                div()
                                    .w_full()
                                    .p(px(10.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .when(!acts.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(px(4.5))
                                                .children(acts.into_iter().take(8).map(|a| {
                                                    div()
                                                        .px(px(7.0))
                                                        .py(px(2.0))
                                                        .rounded(px(6.0))
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.glass_border)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_secondary)
                                                        .child(a)
                                                })),
                                        )
                                    })
                                    .when(!tbls.is_empty(), |box_el| {
                                        let txt = tbls
                                            .iter()
                                            .map(|(n, r)| format!("{} ({})", n, format_cn_rows(*r)))
                                            .collect::<Vec<_>>()
                                            .join(" · ");
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.jade_ok)
                                                .child(format!("物化新表：{}", txt)),
                                        )
                                    })
                                    .when(!exps.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.accent)
                                                .child(format!("导出交付：{}", exps.join(" · "))),
                                        )
                                    })
                                    .when(!taints.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.amber_warn)
                                                .child(format!(
                                                    "涉密污点护栏已护航：[{}]",
                                                    taints.join(", ")
                                                )),
                                        )
                                    }),
                            )
                        });
                        if rows.is_empty() {
                            el
                        } else {
                            let preview_rows: Vec<Vec<String>> = rows.iter().take(6).cloned().collect();
                            el.child(self.render_artifact_grid_box(
                                uid,
                                headers,
                                preview_rows,
                                total_rows,
                                pal,
                                ts,
                                cx,
                            ))
                        }
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_execution_step_detail(
        &self,
        turn_id: usize,
        step_idx: usize,
        step: &AgentExecutionStep,
        chart_mode: ArtifactChartMode,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let uid = turn_id * 1000 + step_idx + 500;
        let detail_charts: Vec<AnyElement> = step
            .charts
            .iter()
            .enumerate()
            .map(|(ci, spec)| {
                self.render_native_gpu_chart_card(
                    uid * 100 + ci + 1,
                    spec.clone(),
                    chart_mode,
                    pal,
                    ts,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .children(detail_charts)
            .child(if let Some(ref art) = step.artifact {
                self.render_single_artifact_block(uid, art.clone(), code_font, pal, ts, cx)
                    .into_any_element()
            } else {
                self.render_execution_step_card(
                    turn_id, step_idx, step, chart_mode, code_font, pal, ts, cx,
                )
                .into_any_element()
            })
    }

    fn render_single_artifact_block(
        &self,
        uid: usize,
        artifact: AgentArtifact,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        match artifact {
            AgentArtifact::SqlResult {
                sql,
                headers,
                sample_rows,
                total_rows,
                elapsed_ms,
            } => self.render_code_and_grid_artifact(
                uid,
                "DuckDB SQL 产物".to_string(),
                "sql",
                sql,
                headers,
                sample_rows,
                total_rows,
                elapsed_ms,
                None,
                code_font,
                pal,
                ts,
                cx,
            ),
            AgentArtifact::PythonCleanResult {
                table_name,
                script,
                headers,
                sample_rows,
                total_rows,
                stdout_log,
                elapsed_ms,
            } => self.render_code_and_grid_artifact(
                uid,
                format!("RustPython 离线清洗 → {}", table_name),
                "python",
                script,
                headers,
                sample_rows,
                total_rows,
                elapsed_ms,
                if stdout_log.trim().is_empty() {
                    None
                } else {
                    Some(stdout_log)
                },
                code_font,
                pal,
                ts,
                cx,
            ),
            AgentArtifact::PythonWorkbenchResult {
                title,
                script,
                action_summaries,
                created_tables,
                exported_files,
                headers,
                sample_rows,
                total_rows,
                stdout_log,
                tainted_secret_columns,
                elapsed_ms,
            } => {
                let mut log_sections = Vec::new();
                if !action_summaries.is_empty() {
                    log_sections.push(format!("桥接动作：{}", action_summaries.join("；")));
                }
                if !created_tables.is_empty() {
                    let tbl_str = created_tables
                        .iter()
                        .map(|(n, r)| format!("{}({})", n, format_cn_rows(*r)))
                        .collect::<Vec<_>>()
                        .join("、");
                    log_sections.push(format!("产出新表：{}", tbl_str));
                }
                if !exported_files.is_empty() {
                    log_sections.push(format!("导出交付：{}", exported_files.join("、")));
                }
                if !tainted_secret_columns.is_empty() {
                    log_sections.push(format!(
                        "涉密护栏列：[{}]",
                        tainted_secret_columns.join(", ")
                    ));
                }
                if !stdout_log.trim().is_empty() {
                    log_sections.push(stdout_log);
                }
                let combined_log = if log_sections.is_empty() {
                    None
                } else {
                    Some(log_sections.join("\n"))
                };
                self.render_code_and_grid_artifact(
                    uid,
                    format!("Python Workbench · {}", title),
                    "python",
                    script,
                    headers,
                    sample_rows,
                    total_rows,
                    elapsed_ms,
                    combined_log,
                    code_font,
                    pal,
                    ts,
                    cx,
                )
            }
        }
    }

    fn fmt_chart_metric(v: f64) -> String {
        if !v.is_finite() {
            return "—".to_string();
        }
        let abs = v.abs();
        if abs >= 1e8 {
            format!("{:.2}亿", v / 1e8)
        } else if abs >= 1e4 {
            format!("{:.2}万", v / 1e4)
        } else if (v - v.round()).abs() < 1e-6 && abs < 1e9 {
            format!("{}", v.round() as i64)
        } else if abs >= 100.0 {
            format!("{:.1}", v)
        } else {
            format!("{:.2}", v)
        }
    }

    fn render_native_gpu_chart_card(
        &self,
        turn_id: usize,
        spec: AgentChartSpec,
        mode: ArtifactChartMode,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let points: Vec<ChartDataPoint> = spec.points.clone();
        let accent = pal.accent;
        let pulse = pal.pulse;
        let resolved_mode = match mode {
            ArtifactChartMode::Auto => match spec.kind {
                AgentChartKind::Line => ArtifactChartMode::Line,
                AgentChartKind::Bar => ArtifactChartMode::Bar,
            },
            other => other,
        };
        let mode_items = [
            (ArtifactChartMode::Auto, "智能"),
            (ArtifactChartMode::Bar, "柱状"),
            (ArtifactChartMode::Line, "趋势"),
            (ArtifactChartMode::TableOnly, "收起"),
        ];

        // 计算三联 KPI 摘要指标（峰值 / 均值 / 合计），供图表顶部一瞥洞察
        let count_f = points.len().max(1) as f64;
        let sum_val: f64 = points
            .iter()
            .map(|p| if p.value.is_finite() { p.value } else { 0.0 })
            .sum();
        let avg_val = sum_val / count_f;
        let peak_pt = points
            .iter()
            .filter(|p| p.value.is_finite())
            .max_by(|a, b| a.value.partial_cmp(&b.value).unwrap_or(std::cmp::Ordering::Equal))
            .cloned();
        let positive_sum: f64 = points
            .iter()
            .filter(|p| p.value.is_finite() && p.value > 0.0)
            .map(|p| p.value)
            .sum();

        div()
            .w_full()
            .rounded(px(16.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .shadow(pal.glass_panel_shadow(None))
            .overflow_hidden()
            .flex()
            .flex_col()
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
                            .flex_col()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(spec.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(match &spec.subtitle {
                                        Some(sub) => format!(
                                            "{} · {} × {} · {} 组",
                                            sub,
                                            spec.x_label,
                                            spec.y_label,
                                            points.len()
                                        ),
                                        None => format!(
                                            "{} × {} · {} 组",
                                            spec.x_label,
                                            spec.y_label,
                                            points.len()
                                        ),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(2.5))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(mode_items.into_iter().map(|(m, lbl)| {
                                let on = m == mode;
                                div()
                                    .id(("chart-mode-btn", turn_id * 10 + m as usize))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(if on {
                                        pal.accent
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .hover(|s| {
                                        if on {
                                            s
                                        } else {
                                            s.bg(pal.surface_hover)
                                        }
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(if on {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if on {
                                        pal.accent_fg
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent.agent_chart_mode = m;
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            })),
                    ),
            )
            // 三联 KPI 摘要条（峰值 / 均值 / 合计）
            .when(resolved_mode != ArtifactChartMode::TableOnly && !points.is_empty(), |el| {
                let peak_val_text = peak_pt
                    .as_ref()
                    .map(|p| Self::fmt_chart_metric(p.value))
                    .unwrap_or_else(|| "—".to_string());
                let peak_label_short: Option<String> = peak_pt.as_ref().map(|p| {
                    let s: String = p.label.chars().take(10).collect();
                    if p.label.chars().count() > 10 {
                        format!("{}…", s)
                    } else {
                        s
                    }
                });
                el.child(
                    div()
                        .px(px(16.0))
                        .py(px(9.0))
                        .bg(pal.surface_subtle)
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("峰值")
                                        .when_some(peak_label_short, |d, lbl| {
                                            d.child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_color(pal.ink_muted)
                                                    .child(format!("· {}", lbl)),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child(peak_val_text),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(pal.hairline))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("均值"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(Self::fmt_chart_metric(avg_val)),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(pal.hairline))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("合计"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(Self::fmt_chart_metric(sum_val)),
                                ),
                        ),
                )
            })
            .when(resolved_mode != ArtifactChartMode::TableOnly && !points.is_empty(), |el| {
                let y_name = spec.y_label.clone();
                let chart_body: AnyElement = match resolved_mode {
                    ArtifactChartMode::Auto | ArtifactChartMode::Bar => BarChart::new(points)
                        .id(("agent-gpu-bar", turn_id))
                        .name(y_name)
                        .band(|d: &ChartDataPoint| d.label.clone())
                        .value(|d: &ChartDataPoint| d.value)
                        .value_axis(true)
                        .value_tick_count(4)
                        .value_tick_format(Self::fmt_chart_metric)
                        .band_tick_count(6)
                        .grid(true)
                        .grid_dashed(true)
                        .corner_radii(Corners {
                            top_left: px(6.0),
                            top_right: px(6.0),
                            bottom_left: px(0.0),
                            bottom_right: px(0.0),
                        })
                        .fill_gradient(move |_, _, _| {
                            [
                                linear_color_stop(accent.opacity(0.24), 0.0),
                                linear_color_stop(accent, 1.0),
                            ]
                        })
                        .tooltip_title(|d: &ChartDataPoint| SharedString::from(d.label.clone()))
                        .tooltip_value(move |_, v| {
                            if positive_sum > 0.0 && v >= 0.0 {
                                SharedString::from(format!(
                                    "{}（占比 {:.1}%）",
                                    Self::fmt_chart_metric(v),
                                    (v / positive_sum) * 100.0
                                ))
                            } else {
                                SharedString::from(Self::fmt_chart_metric(v))
                            }
                        })
                        .into_any_element(),
                    ArtifactChartMode::Line => AreaChart::new(points)
                        .id(("agent-gpu-area", turn_id))
                        .x(|d: &ChartDataPoint| d.label.clone())
                        .y(|d: &ChartDataPoint| d.value)
                        .natural()
                        .stroke(pulse)
                        .fill(linear_gradient(
                            180.0,
                            linear_color_stop(pulse.opacity(0.32), 0.0),
                            linear_color_stop(pulse.opacity(0.02), 1.0),
                        ))
                        .name(y_name)
                        .y_axis(true)
                        .y_tick_count(4)
                        .y_tick_format(Self::fmt_chart_metric)
                        .grid(true)
                        .grid_dashed(true)
                        .tooltip_title(|d: &ChartDataPoint| SharedString::from(d.label.clone()))
                        .tooltip_value(move |_, _, v| {
                            if positive_sum > 0.0 && v >= 0.0 {
                                SharedString::from(format!(
                                    "{}（占比 {:.1}%）",
                                    Self::fmt_chart_metric(v),
                                    (v / positive_sum) * 100.0
                                ))
                            } else {
                                SharedString::from(Self::fmt_chart_metric(v))
                            }
                        })
                        .into_any_element(),
                    ArtifactChartMode::TableOnly => div().into_any_element(),
                };
                el.child(
                    div()
                        .w_full()
                        .h(px(248.0))
                        .px(px(18.0))
                        .py(px(16.0))
                        .child(chart_body),
                )
            })
    }

    /// 影子草稿分区 (`__aurry_stage`) 一键转正 / 清空审核条（无影子表时返回 None，零像素占空）
    pub(crate) fn render_shadow_stage_review_bar(
        &self,
        scope_tag: &'static str,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shadow_cards: Vec<aurry_proto::FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| c.table_ref.schema == "__aurry_stage")
            .cloned()
            .collect();
        if shadow_cards.is_empty() {
            return None;
        }
        let count = shadow_cards.len();
        Some(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(pal.amber_soft)
                .border_1()
                .border_color(pal.amber_warn.opacity(0.45))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.5))
                                .child(vec_icon(IconName::Shield, 13.0, pal.amber_warn))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(format!(
                                            "影子草稿区待审核（{} 张表 · 原正式区未受影响）",
                                            count
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .id(("discard-shadow-all", scope_tag.len()))
                                .cursor_pointer()
                                .px(px(9.0))
                                .py(px(2.5))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.cinnabar_danger.opacity(0.45))
                                .hover(|s| s.opacity(0.85))
                                .text_size(px(10.0))
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::DiscardShadowSchema,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("已清空影子草稿区（零残留）", cx);
                                }))
                                .child("清空草稿"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(shadow_cards.into_iter().enumerate().map(|(i, card)| {
                            let tref_open = card.table_ref.clone();
                            let tref_promote = card.table_ref.clone();
                            let tname = card.table_ref.name.clone();
                            let tname_toast = tname.clone();
                            div()
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(8.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id(("shadow-preview-tbl", scope_tag.len() * 100 + i))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(pal.accent))
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::FocusTable {
                                                    table: tref_open.clone(),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(format!(
                                            "{} ({})",
                                            tname,
                                            format_cn_table_rows(
                                                card.row_count,
                                                card.table_ref.is_view
                                            )
                                        )),
                                )
                                .child(
                                    div()
                                        .id(("shadow-promote-tbl", scope_tag.len() * 100 + i))
                                        .cursor_pointer()
                                        .px(px(7.5))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(pal.jade_soft)
                                        .border_1()
                                        .border_color(pal.jade_ok.opacity(0.55))
                                        .hover(|s| s.opacity(0.86))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.jade_ok)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::PromoteShadowTable {
                                                    table: tref_promote.clone(),
                                                    target_schema: "main".into(),
                                                    overwrite: false,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast(
                                                format!("已将影子表「{}」转正至默认分区", tname_toast),
                                                cx,
                                            );
                                        }))
                                        .child("转正入库"),
                                )
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_artifact_standby_card(&self, pal: InkPalette, ts: TypeScale) -> impl IntoElement {
        let table_count = self.snapshot.folio_cards.len();
        let mem_count = self.snapshot.workspace_memories.len();
        let skill_count = self.snapshot.procedural_skills.len();
        div()
            .p(px(22.0))
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(vec_icon(IconName::Cpu, 15.0, pal.pulse))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("产物与原生 GPU 图表舱就绪"),
                    ),
            )
            .child(
                div()
                    .text_size(ts.caption)
                    .line_height(relative(1.65))
                    .text_color(pal.ink_muted)
                    .child("当智能助手执行 DuckDB SQL 聚合或 RustPython 清洗后，这里将自动呈现可交互柱状/折线图、完整执行脚本与高密度结果网格。"),
            )
            .child(
                div()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .font_features(tabular_nums())
                    .text_size(px(10.5))
                    .text_color(pal.ink_faint)
                    .child(format!(
                        "已挂载：{} 张数据表 · {} 条业务口径 · {} 枚个人口令",
                        table_count, mem_count, skill_count
                    )),
            )
    }

    /// 视界舱 Tab 3：「脱敏对照」— 量子空气锁红绿对照视图
    fn render_turn_airlock_diff_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(report) = selected_turn.and_then(|t| t.airlock_diff.as_ref()) {
            return render_airlock_diff_view(report, false, pal, ts);
        }

        let posture = self.snapshot.settings.security_posture;
        let (_, pos_col) = security_posture_visual(posture, pal);
        div()
            .p(px(22.0))
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(vec_icon(IconName::ShieldCheck, 15.0, pos_col))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(format!("当前量子护栏：{}", posture.badge_label())),
                    ),
            )
            .child(
                div()
                    .text_size(ts.caption)
                    .line_height(relative(1.65))
                    .text_color(pal.ink_muted)
                    .child(match posture {
                        SecurityPosture::PublicAirlock => {
                            "本轮尚未触发云端出境请求。发送包含姓名、身份证、手机或专有涉密词的问题后，这里将即时呈现「本地明文 ⇄ 网卡实发密文」量子对照与可逆映射词典。"
                        }
                        SecurityPosture::TrustedIntranet => {
                            "当前处于「内网直连」态，请求仅发往白名单局域网模型，无需外部脱敏重写。"
                        }
                        SecurityPosture::OfflineAirgap => {
                            "当前处于「纯离线熔断」态，一切外部网络出境均被物理阻断。"
                        }
                    }),
            )
            .child(
                div()
                    .id("diff-tab-open-sim")
                    .cursor_pointer()
                    .self_start()
                    .px(px(12.0))
                    .py(px(6.5))
                    .rounded_full()
                    .bg(pal.glass_pill)
                    .border_1()
                    .border_color(pal.glass_border)
                    .hover(|s| s.border_color(pal.accent_border))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent)
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.control.security_subtab = crate::control_view::SecuritySubTab::Simulator;
                        this.open_preferences_section(ControlSection::Security, win, cx);
                    }))
                    .child(vec_icon(IconName::Sparkles, 12.0, pal.accent))
                    .child("前往设置体验零消耗脱敏沙盘"),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_code_and_grid_artifact(
        &self,
        uid: usize,
        header_title: String,
        lang: &str,
        code: String,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        elapsed_ms: u64,
        stdout_log: Option<String>,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_sql = lang == "sql";
        let is_py = lang == "python";
        let code_copy = code.clone();
        let sql_load = code.clone();
        let py_load = code.clone();
        let recipe_title = header_title.clone();
        let fenced_code = format!("```{}\n{}\n```", lang, code);

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .rounded(px(13.0))
                    .bg(pal.glass_panel_soft)
                    .border_1()
                    .border_color(pal.glass_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(8.5))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(header_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child(format!(
                                                "{} · {}ms",
                                                format_cn_rows(total_rows),
                                                elapsed_ms
                                            )),
                                    )
                                    .when(is_sql, |r| {
                                        r.child(
                                            div()
                                                .id(("artifact-load-sql", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.load_sql_into_editor_and_open(
                                                        sql_load.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(IconName::Play, 9.5, pal.accent))
                                                .child("载入 SQL 复现"),
                                        )
                                    })
                                    .when(is_py, |r| {
                                        let py_save = py_load.clone();
                                        let py_title = recipe_title.clone();
                                        r.child(
                                            div()
                                                .id(("artifact-load-py", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.pulse_soft)
                                                .border_1()
                                                .border_color(pal.pulse.opacity(0.6))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.pulse)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.load_python_into_editor_and_open(
                                                        py_load.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(IconName::Play, 9.5, pal.pulse))
                                                .child("载入 Python 复跑"),
                                        )
                                        .child(
                                            div()
                                                .id(("artifact-save-recipe", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.jade_soft)
                                                .border_1()
                                                .border_color(pal.jade_ok.opacity(0.55))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.jade_ok)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.save_python_script_as_recipe(
                                                        &py_title,
                                                        py_save.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("存为 0 Token 配方"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(("artifact-copy-code", uid))
                                            .cursor_pointer()
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.glass_border)
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    code_copy.clone(),
                                                ));
                                                this.show_ephemeral_toast("已复制执行代码", cx);
                                            }))
                                            .child("复制"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(render_editorial_markdown(
                                ("artifact-code-md", uid),
                                &fenced_code,
                                false,
                                13.0,
                                pal,
                                code_font.clone(),
                                cx.entity(),
                            )),
                    ),
            )
            .when_some(stdout_log, |el, log| {
                el.child(
                    div()
                        .px(px(13.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .font_family(code_font)
                        .text_size(px(10.5))
                        .text_color(pal.ink_secondary)
                        .child(log),
                )
            })
            .when(!sample_rows.is_empty(), |el| {
                el.child(self.render_artifact_grid_box(
                    uid,
                    headers,
                    sample_rows,
                    total_rows,
                    pal,
                    ts,
                    cx,
                ))
            })
            .child(
                div()
                    .id(("agent-open-in-sheet", uid))
                    .cursor_pointer()
                    .h(px(36.0))
                    .rounded(px(10.0))
                    .bg(pal.accent)
                    .hover(|s| s.opacity(0.9))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_fg)
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.apply_action(
                            WorkbenchAction::SwitchStage(SpatialStage::Sheet),
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(vec_icon(IconName::Table2, 13.5, pal.accent_fg))
                    .child("在全屏数据表中打开"),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_artifact_grid_box(
        &self,
        uid: usize,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let col_n = headers.len().max(1);
        let min_grid_w = px((col_n as f32 * 114.0).max(380.0));
        let tsv_copy = format_table_tsv(&headers, &sample_rows);

        div()
            .rounded(px(13.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(6.5))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .text_size(px(10.0))
                            .text_color(pal.ink_faint)
                            .child(format!(
                                "结果预览 · 展示前 {} 行 / 共 {}",
                                sample_rows.len(),
                                format_cn_rows(total_rows)
                            )),
                    )
                    .child(
                        div()
                            .id(("artifact-copy-tsv", uid))
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.accent_border))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(10.0))
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(tsv_copy.clone()));
                                this.show_ephemeral_toast("已复制结果预览 (TSV)", cx);
                            }))
                            .child(vec_icon(IconName::Copy, 9.5, pal.ink_muted))
                            .child("复制表格"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .overflow_x_scrollbar()
                    .child(
                        div()
                            .min_w(min_grid_w)
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(32.0))
                                    .w_full()
                                    .border_b_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .children(headers.iter().enumerate().map(|(i, h)| {
                                        div()
                                            .flex_1()
                                            .min_w(px(104.0))
                                            .px(px(10.0))
                                            .when(i + 1 < col_n, |d| {
                                                d.border_r_1().border_color(pal.hairline)
                                            })
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(h.clone())
                                    })),
                            )
                            .children(sample_rows.iter().enumerate().map(|(ri, r)| {
                                div()
                                    .h(px(29.0))
                                    .w_full()
                                    .when(ri > 0, |d| d.border_t_1().border_color(pal.hairline))
                                    .flex()
                                    .children(r.iter().enumerate().map(|(ci, c)| {
                                        div()
                                            .flex_1()
                                            .min_w(px(104.0))
                                            .px(px(10.0))
                                            .when(ci + 1 < col_n, |d| {
                                                d.border_r_1().border_color(pal.hairline)
                                            })
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .child(c.clone())
                                    }))
                            })),
                    ),
            )
    }
}
