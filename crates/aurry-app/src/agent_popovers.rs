//! 智能助手 · 模型切换浮窗、多会话线程浮窗与侧边微刻点导航轨

use aurry_proto::{LlmProviderPreset, format_token_count_short};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::AgentTurnRecord;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, ControlSection};

impl AurryWorkspace {
    /// 沉浸式对话顶栏「快捷切模型」悬浮毛玻璃浮窗（支持一键切换预设、自定义接口与探测出的可用模型）
    pub(crate) fn render_agent_model_switcher_popover(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cfg = self.snapshot.settings.llm_config.clone();
        let active_custom_id = cfg.active_custom_endpoint_id.clone();
        let cur_preset = cfg.provider;
        let cur_model = cfg.model.clone();
        let probed_models = self
            .control.llm_probe_report
            .as_ref()
            .map(|r| r.available_models.clone())
            .unwrap_or_default();
        let custom_eps = cfg.custom_endpoints.clone();
        let testing = self.control.llm_testing;

        div()
            .id("agent-model-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.agent.agent_model_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("agent-model-popover")
                    .occlude()
                    .absolute()
                    .bottom(px(126.0))
                    .right(px(36.0))
                    .w(px(336.0))
                    .max_h(px(460.0))
                    .rounded(px(14.0))
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(pal.pulse)))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(11.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(vec_icon(IconName::Sparkles, 12.5, pal.pulse))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("切换推理模型"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("agent-quick-probe-btn")
                                    .cursor_pointer()
                                    .px(px(8.5))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .hover(|s| s.opacity(0.85))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.pulse)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !this.control.llm_testing {
                                            this.run_llm_connectivity_test(win, cx);
                                        }
                                    }))
                                    .child(if testing { "探测中…" } else { "探测模型" }),
                            ),
                    )
                    .child(
                        div()
                            .id("agent-model-popover-scroll")
                            .flex_1()
                            .min_h_0()
                            .max_h(px(356.0))
                            .overflow_y_scrollbar()
                            .p(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .when(!probed_models.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!(
                                                    "当前接口探测模型 ({})",
                                                    probed_models.len()
                                                )),
                                        )
                                        .children(probed_models.into_iter().take(24).enumerate().map(
                                            |(mi, info)| {
                                                let active =
                                                    info.id.eq_ignore_ascii_case(&cur_model);
                                                let ctx_s = info.context_window.map(|c| {
                                                    format_token_count_short(c as usize)
                                                });
                                                let info_c = info.clone();
                                                div()
                                                    .id(("quick-probed-m", mi))
                                                    .cursor_pointer()
                                                    .px(px(9.0))
                                                    .py(px(6.0))
                                                    .rounded(px(8.0))
                                                    .bg(if active {
                                                        pal.pulse_soft
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .hover(|s| s.bg(pal.surface_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.0))
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.select_probed_llm_model(
                                                                info_c.clone(),
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .font_family(mono_font_family())
                                                            .text_size(px(11.0))
                                                            .font_weight(if active {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(if active {
                                                                pal.pulse
                                                            } else {
                                                                pal.ink_primary
                                                            })
                                                            .child(info.id),
                                                    )
                                                    .when_some(ctx_s, |d, cs| {
                                                        d.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .font_family(mono_font_family())
                                                                .text_size(px(9.5))
                                                                .text_color(pal.ink_faint)
                                                                .child(cs),
                                                        )
                                                    })
                                            },
                                        )),
                                )
                            })
                            .when(!custom_eps.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child("自定义接口"),
                                        )
                                        .children(custom_eps.into_iter().enumerate().map(|(ci, ep)| {
                                            let is_on = active_custom_id.as_deref() == Some(&ep.id);
                                            let ep_id = ep.id.clone();
                                            div()
                                                .id(("quick-custom-ep", ci))
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(if is_on {
                                                    pal.accent_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.agent.agent_model_menu_open = false;
                                                    this.select_custom_llm_endpoint(
                                                        ep_id.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(ts.caption)
                                                        .font_weight(if is_on {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_on {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_primary
                                                        })
                                                        .child(ep.name),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(mono_font_family())
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_faint)
                                                        .child(ep.model),
                                                )
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .px(px(4.0))
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child("内置引擎预设"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(5.0))
                                            .children(LlmProviderPreset::ALL.into_iter().enumerate().map(
                                                |(pi, p)| {
                                                    let is_on = active_custom_id.is_none()
                                                        && cur_preset == p;
                                                    div()
                                                        .id(("quick-preset-m", pi))
                                                        .cursor_pointer()
                                                        .px(px(9.0))
                                                        .py(px(4.5))
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(if is_on {
                                                            pal.pulse
                                                        } else {
                                                            pal.border
                                                        })
                                                        .bg(if is_on {
                                                            pal.pulse_soft
                                                        } else {
                                                            pal.surface_subtle
                                                        })
                                                        .hover(|s| s.border_color(pal.accent_border))
                                                        .text_size(px(10.5))
                                                        .text_color(if is_on {
                                                            pal.pulse
                                                        } else {
                                                            pal.ink_secondary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, win, cx| {
                                                                this.agent.agent_model_menu_open = false;
                                                                this.select_llm_preset(p, win, cx);
                                                            },
                                                        ))
                                                        .child(p.label_cn())
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("agent-open-full-llm-prefs")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(14.0))
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(pal.accent)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.agent.agent_model_menu_open = false;
                                this.open_preferences_section(ControlSection::Assistant, win, cx);
                            }))
                            .child("完整接口、密钥与上下文设置")
                            .child(vec_icon(IconName::ArrowRight, 11.5, pal.accent)),
                    ),
            )
    }

    /// 悬浮毛玻璃轻量会话切换浮窗（零常驻占位，按需优雅呼出）
    pub(crate) fn render_agent_session_popover(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let archived = self.agent.agent_sessions.clone();
        let active_has_turns = !self.agent.agent_turns.is_empty();
        let active_title = self
            .agent.agent_turns
            .first()
            .map(|t| t.prompt.clone())
            .unwrap_or_else(|| "当前空白星轨".to_string());
        let active_turns_n = self.agent.agent_turns.len();

        div()
            .id("agent-session-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.agent.agent_session_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("agent-session-popover")
                    .occlude()
                    .absolute()
                    .top(px(10.0))
                    .left(px(148.0))
                    .w(px(328.0))
                    .max_h(px(420.0))
                    .rounded(px(15.0))
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(pal.pulse)))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(11.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(div().size(px(5.5)).rounded_full().bg(pal.pulse))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("星轨会话线程"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sess-pop-new-btn")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.agent.agent_session_menu_open = false;
                                        this.start_new_agent_session(cx);
                                    }))
                                    .child(vec_icon(IconName::Plus, 10.5, pal.accent))
                                    .child("新建"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            // 当前活跃会话行
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(8.5))
                                    .rounded(px(10.0))
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child(active_title),
                                            )
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.pulse)
                                                    .child(if active_has_turns {
                                                        format!("当前进行中 · {} 轮对话", active_turns_n)
                                                    } else {
                                                        "当前进行中 · 待命".to_string()
                                                    }),
                                            ),
                                    )
                                    .child(vec_icon(IconName::Check, 13.0, pal.pulse)),
                            )
                            // 已归档的历史会话清单
                            .when(!archived.is_empty(), |col| {
                                col.child(
                                    div()
                                        .px(px(6.0))
                                        .pt(px(6.0))
                                        .pb(px(2.0))
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("已保留的历史星轨"),
                                )
                                .children(archived.into_iter().rev().map(|sess| {
                                    let sid = sess.id;
                                    let del_id = sess.id;
                                    let sess_running = self.is_session_running(&sess.session_uid);
                                    let sess_pending =
                                        Self::session_has_pending_interaction(&sess.turns);
                                    let art_n = sess
                                        .turns
                                        .iter()
                                        .filter(|t| t.artifact.is_some() || t.chart.is_some())
                                        .count();
                                    div()
                                        .id(("sess-hist-item", sid))
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(px(9.5))
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.switch_to_agent_session(sid, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .when(sess_running || sess_pending, |r| {
                                                            r.child(div().size(px(5.5)).flex_shrink_0().rounded_full().bg(if sess_pending { pal.amber_warn } else { pal.jade_ok }))
                                                        })
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_size(ts.caption)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(pal.ink_primary)
                                                                .child(sess.title),
                                                        )
                                                        .when(sess_pending || sess_running, |r| {
                                                            let (bg, fg, lbl) = if sess_pending {
                                                                (pal.amber_soft, pal.amber_warn, "待确认")
                                                            } else {
                                                                (pal.jade_soft, pal.jade_ok, "后台运行")
                                                            };
                                                            r.child(div().flex_shrink_0().px(px(5.5)).py(px(0.5)).rounded_full().bg(bg).text_size(px(9.0)).font_weight(FontWeight::SEMIBOLD).text_color(fg).child(lbl))
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .font_features(tabular_nums())
                                                        .text_size(px(10.0))
                                                        .text_color(pal.ink_faint)
                                                        .child(format!(
                                                            "{}{} 轮{}{}",
                                                            if sess.workspace_label.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!("{} · ", sess.workspace_label)
                                                            },
                                                            sess.turns.len(),
                                                            if art_n > 0 {
                                                                format!(" · {} 产物", art_n)
                                                            } else {
                                                                String::new()
                                                            },
                                                            if sess.updated_label.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!(" · {}", sess.updated_label)
                                                            }
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("sess-del-item", del_id))
                                                .cursor_pointer()
                                                .p(px(4.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.cinnabar_soft))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_archived_agent_session(del_id, cx);
                                                }))
                                                .child(vec_icon(
                                                    IconName::X,
                                                    11.0,
                                                    pal.ink_muted,
                                                )),
                                        )
                                }))
                            }),
                    ),
            )
    }

    /// DeepSeek 风格无框浮游微刻导航点（点击精准直达任意对话章节，上下微键快速切换）
    pub(crate) fn render_deepseek_floating_scrubber(
        &self,
        turns: &[AgentTurnRecord],
        active_idx: usize,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dim_tick = pal.tick_dim();
        let hover_tick = pal.tick_hover();
        let total = turns.len();

        div()
            .absolute()
            .left(px(14.0))
            .top(px(56.0))
            .bottom(px(132.0))
            .w(px(26.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(total > 1, |col| {
                let can_prev = active_idx > 0;
                col.child(
                    div()
                        .id("ds-tick-prev")
                        .cursor(if can_prev {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::Arrow
                        })
                        .size(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_prev, |d| {
                            d.hover(|s| s.bg(pal.glass_pill))
                                .tooltip(|window, cx| Tooltip::new("跳至上一轮对话").build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_agent_to_turn(active_idx.saturating_sub(1), cx);
                                }))
                        })
                        .child(vec_icon(
                            IconName::ChevronUp,
                            11.5,
                            if can_prev { pal.ink_muted } else { dim_tick },
                        )),
                )
            })
            .children(turns.iter().enumerate().map(|(i, t)| {
                let is_active = i == active_idx;
                let step_n = t.execution_steps.len();
                let is_rich = step_n > 0
                    || t.artifact.is_some()
                    || t.chart.is_some()
                    || t.response.chars().count() >= 180;
                let preview: String = t.prompt.chars().take(34).collect();
                let ellipsis = if t.prompt.chars().count() > 34 {
                    "…"
                } else {
                    ""
                };
                let tip_text = if step_n > 0 {
                    format!("#{:02}  {}{}  ({} 步执行)", t.id, preview, ellipsis, step_n)
                } else {
                    format!("#{:02}  {}{}", t.id, preview, ellipsis)
                };
                let fill_col = if t.is_streaming {
                    pal.pulse
                } else if is_active {
                    pal.accent
                } else {
                    dim_tick
                };

                div()
                    .id(("ds-tick", i))
                    .cursor_pointer()
                    .w(px(22.0))
                    .py(px(2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump_agent_to_turn(i, cx);
                    }))
                    .child(
                        div()
                            .w(if is_active {
                                px(5.0)
                            } else if is_rich {
                                px(3.5)
                            } else {
                                px(6.5)
                            })
                            .h(if is_active {
                                px(20.0)
                            } else if is_rich {
                                px(14.0)
                            } else {
                                px(6.5)
                            })
                            .rounded_full()
                            .bg(fill_col)
                            .when(is_active || t.is_streaming, |d| {
                                d.shadow(vec![BoxShadow {
                                    color: if t.is_streaming {
                                        pal.pulse.opacity(0.68)
                                    } else {
                                        pal.accent.opacity(0.55)
                                    },
                                    offset: point(px(0.0), px(0.0)),
                                    blur_radius: px(9.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                            })
                            .hover(move |s| {
                                if is_active {
                                    s
                                } else {
                                    s.bg(hover_tick)
                                }
                            }),
                    )
            }))
            .when(total > 1, |col| {
                let can_next = active_idx + 1 < total;
                col.child(
                    div()
                        .id("ds-tick-next")
                        .cursor(if can_next {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::Arrow
                        })
                        .size(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_next, |d| {
                            d.hover(|s| s.bg(pal.glass_pill))
                                .tooltip(|window, cx| Tooltip::new("跳至下一轮对话").build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_agent_to_turn((active_idx + 1).min(total - 1), cx);
                                }))
                        })
                        .child(vec_icon(
                            IconName::ChevronDown,
                            11.5,
                            if can_next { pal.ink_muted } else { dim_tick },
                        )),
                )
            })
    }
}
