use aurry_agent::compute_contextual_chips;
use aurry_proto::{CompletionKind, SecurityPosture, SpatialStage, WorkbenchAction};
use aurry_storage::cn_format::{format_warm_time, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::{AgentRightTab, TraceStatus, render_editorial_markdown};

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    mono_font_family, resolve_editor_font_family, security_posture_visual, tabular_nums, vec_icon,
};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 全空间统一右上角：精工药丸形态「偏好设置」按键（内置安全护栏状态指示点与悬停中文提示）
    pub(crate) fn render_top_utility_cluster(
        &self,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, sec_dot_color) =
            security_posture_visual(self.snapshot.settings.security_posture, pal);
        let in_control = self.snapshot.stage == SpatialStage::Control;

        let active_op = self
            .tasks.active_heavy_op
            .as_ref()
            .map(|op| {
                let secs = op.started_at.elapsed().as_secs_f32();
                let dur = if secs < 10.0 {
                    format!("{:.1}s", secs)
                } else {
                    format!("{:.0}s", secs)
                };
                (op.label.clone(), dur)
            })
            .or_else(|| {
                if self.kernel.has_pending_write_jobs() {
                    Some(("DuckDB 引擎计算中…".to_string(), String::new()))
                } else {
                    None
                }
            });

        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .when_some(active_op, |el, (label, dur)| {
                el.child(
                    div()
                        .id("active-heavy-op-pill")
                        .h(px(26.0))
                        .pl(px(10.0))
                        .pr(px(5.0))
                        .rounded_full()
                        .bg(pal.dock_pill())
                        .border_1()
                        .border_color(pal.accent_border)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().size(px(6.5)).rounded_full().bg(pal.accent))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child(label),
                        )
                        .when(!dur.is_empty(), |el| {
                            el.child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_muted)
                                    .child(dur),
                            )
                        })
                        .child(
                            div()
                                .id("cancel-heavy-op-btn")
                                .cursor_pointer()
                                .h(px(18.0))
                                .px(px(7.0))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger)
                                        .text_color(pal.cinnabar_fg)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.cinnabar_danger)
                                .tooltip(|window, cx| {
                                    Tooltip::new("立即物理中断正在执行的 DuckDB 计算/导出任务")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_heavy_op(cx);
                                }))
                                .child("停止"),
                        ),
                )
            })
            .child(
                div()
                    .id("top-prefs-icon-btn")
                    .cursor_pointer()
                    .h(px(26.0))
                    .px(px(12.0))
                    .rounded_full()
                    .border_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(in_control, |d| {
                        d.bg(pal.accent)
                            .border_color(pal.accent)
                            .shadow(pal.hud_glow_shadow(false))
                    })
                    .when(!in_control, |d| {
                        d.bg(pal.dock_button())
                        .border_color(pal.border_strong)
                        .hover(|s| {
                            s.bg(pal.dock_button_hover())
                            .border_color(pal.accent_border)
                        })
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .tooltip(|window, cx| Tooltip::new("偏好设置 (⌘,)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_preferences_stage(window, cx);
                    }))
                    .child(vec_icon(
                        IconName::SlidersHorizontal,
                        13.0,
                        if in_control {
                            pal.accent_fg
                        } else {
                            pal.ink_primary
                        },
                    ))
                    // 药丸内侧 5px 安全护栏状态微光点
                    .child(
                        div()
                            .size(px(5.0))
                            .rounded_full()
                            .bg(if in_control {
                                pal.accent_fg
                            } else {
                                sec_dot_color
                            }),
                    ),
            )
    }

    /// Apple Pencil 风格流畅自动收起/展开悬浮指令舱（120Hz 帧同步缩放并贴靠右下角，悬停/点击/⌘K 丝滑展开）
    pub(crate) fn render_floating_agent_hud(
        &self,
        hud_t: f32,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let raw_val = self.omni_input.read(cx).value().to_string();
        let is_multiline = raw_val.contains('\n') || raw_val.chars().count() > 54;
        let has_input = !raw_val.trim().is_empty();

        let at_query: Option<(usize, String)> = raw_val.rfind('@').and_then(|pos| {
            let tail = &raw_val[pos + 1..];
            if tail.contains(char::is_whitespace) {
                None
            } else {
                Some((pos, tail.to_string()))
            }
        });
        let slash_query: Option<String> = if at_query.is_none()
            && raw_val.starts_with('/')
            && !raw_val.contains(char::is_whitespace)
        {
            Some(raw_val[1..].to_lowercase())
        } else {
            None
        };
        let is_streaming = self.is_active_session_running();

        let ctx_anchor = match (&self.snapshot.focused_table, &self.sheet.focused_sheet_column) {
            (Some(t), Some(col)) => format!("{} · {}", t.name, col),
            (Some(t), None) => t.name.clone(),
            (None, _) => self.snapshot.workspace_kind.display_title(),
        };

        let in_agent_space = self.snapshot.stage == SpatialStage::AgentSpace;
        // 在沉浸对话页内方案卡与审批卡已直接内联于对话流，非沉浸页（如看表态）才在指令舱上方浮现悬浮确认卡
        let active_decision: Option<(usize, crate::agent_view::PendingUserDecision)> = if !in_agent_space {
            self.agent
                .agent_turns
                .iter()
                .enumerate()
                .rev()
                .find_map(|(ti, t)| {
                    let dec = t.pending_decision.as_ref()?;
                    if dec.answered_choice.is_none() && dec.reply_tx.lock().is_some() {
                        Some((ti, dec.clone()))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let active_approval: Option<(usize, crate::agent_view::PendingToolApproval)> = if !in_agent_space {
            self.agent
                .agent_turns
                .iter()
                .enumerate()
                .rev()
                .find_map(|(ti, t)| {
                    let appr = t.pending_approval.as_ref()?;
                    if appr.decision_receipt.is_none() && appr.reply_tx.lock().is_some() {
                        Some((ti, appr.clone()))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let show_floating_reply =
            !in_agent_space && self.agent.agent_floating_bubble_open && !self.agent.agent_turns.is_empty();
        let show_chips = !has_input
            && at_query.is_none()
            && slash_query.is_none()
            && !show_floating_reply
            && active_decision.is_none()
            && active_approval.is_none()
            && self.status_toast.is_none();
        let suggest_key = self.suggestion_context_key();
        let can_ai_suggest = self.can_request_ai_suggestions();
        let ai_suggest_loading =
            self.agent.ai_suggestions_loading_key.as_deref() == Some(suggest_key.as_str());
        let (contextual_chips, is_ai_sourced) = if show_chips {
            if let Some(ai_chips) = self.agent.ai_suggestions_cache.get(&suggest_key)
                && !ai_chips.is_empty()
            {
                (ai_chips.clone(), true)
            } else {
                (
                    compute_contextual_chips(&self.snapshot, self.sheet.focused_sheet_column.as_deref()),
                    false,
                )
            }
        } else {
            (Vec::new(), false)
        };

        let has_bottom_hscroll = self.snapshot.stage == SpatialStage::Sheet
            || self.snapshot.stage == SpatialStage::ExportStaging
            || (self.snapshot.stage == SpatialStage::ImportStaging
                && self
                    .snapshot
                    .import_session
                    .as_ref()
                    .is_some_and(|s| s.inspected_table_id.is_some()));
        let expanded_w_f32: f32 = if in_agent_space { 760.0 } else { 672.0 };
        let capsule_width = px(expanded_w_f32);
        let t = if in_agent_space {
            1.0
        } else {
            hud_t.clamp(0.0, 1.0)
        };
        let win_w = f32::from(window.bounds().size.width).max(960.0);
        let side_w = if self.should_show_table_sidebar() {
            self.sheet.sidebar.width
        } else {
            0.0
        };
        let stage_w = (win_w - side_w).max(expanded_w_f32 + 40.0);
        let tucked_w: f32 = if is_streaming { 114.0 } else { 46.0 };
        let cur_w = crate::hud_motion::lerp_f32(tucked_w, expanded_w_f32, t);
        let centered_right = ((stage_w - expanded_w_f32) * 0.5).max(20.0);
        let cur_right = if in_agent_space {
            ((win_w - expanded_w_f32) * 0.5).max(20.0)
        } else {
            crate::hud_motion::lerp_f32(20.0, centered_right, t)
        };
        let cur_radius =
            crate::hud_motion::lerp_f32(23.0, if is_multiline { 15.0 } else { 14.0 }, t);
        let show_expanded_chrome = t >= 0.32;
        let show_tucked_orb = !in_agent_space && t < 0.45;
        let orb_alpha = ((0.45 - t) / 0.45).clamp(0.0, 1.0);
        let full_alpha = ((t - 0.32) / 0.68).clamp(0.0, 1.0);
        let chips_alpha = ((t - 0.76) / 0.24).clamp(0.0, 1.0);
        let is_pinned = self.agent.hud_motion.pinned;

        // 在表格页及全屏导入预演页自动抬高至 bottom 48px，让底栏 + 横向滚动条完全露出可拖动
        let bottom_offset = if has_bottom_hscroll { px(48.0) } else { px(22.0) };

        div()
            .id("aurry-hud-motion-anchor")
            .absolute()
            .bottom(bottom_offset)
            .right(px(cur_right))
            .w(px(cur_w))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.0))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.agent.hud_motion.hovered = *hovered;
                if *hovered {
                    this.expand_floating_hud(cx);
                } else {
                    this.schedule_floating_hud_auto_retract(cx);
                }
            }))
            // 0. 悬浮态实时流式对话气泡卡（非沉浸态直接伴随工作台呈现结果，支持一键展开全屏沉浸空间）
            .when(show_floating_reply && show_expanded_chrome, |el| {
                el.child(self.render_floating_agent_reply_card(capsule_width, pal, ts, cx))
            })
            // 0.2. 非沉浸页悬浮决策问询卡
            .when(show_expanded_chrome, |el| {
                el.when_some(active_decision, |el, (dec_turn_idx, dec)| {
                    el.child(self.render_floating_user_decision_card(
                        dec_turn_idx,
                        dec,
                        capsule_width,
                        pal,
                        ts,
                        cx,
                    ))
                })
            })
            // 0.25. 非沉浸页悬浮高危/写改审批提醒条
            .when(show_expanded_chrome, |el| {
                el.when_some(active_approval, |el, (appr_turn_idx, appr)| {
                let title = appr.request.title.clone();
                let is_l2 = appr.request.is_l2_mutation_preview;
                let fork_name = appr
                    .request
                    .suggested_new_table
                    .clone()
                    .unwrap_or_else(|| "结果表_修改版".into());
                el.child(
                    div()
                        .id("hud-approval-dock-card")
                        .occlude()
                        .w(capsule_width)
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(14.0))
                        .bg(pal.amber_soft)
                        .border_1()
                        .border_color(pal.amber_warn)
                        .shadow(pal.popover_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                                .gap(px(7.0))
                                .child(vec_icon(IconName::TriangleAlert, 14.0, pal.amber_warn))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("hud-appr-ok")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(pal.jade_ok)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.jade_fg)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_tool_approval(
                                                appr_turn_idx,
                                                aurry_agent::ToolApprovalDecision::Approve,
                                                cx,
                                            );
                                        }))
                                        .child(if is_l2 { "确认生效" } else { "批准执行" }),
                                )
                                .when(is_l2, |r| {
                                    r.child(
                                        div()
                                            .id("hud-appr-fork")
                                            .cursor_pointer()
                                            .px(px(9.5))
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                            .text_size(px(10.5))
                                            .text_color(pal.accent)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.answer_pending_tool_approval(
                                                    appr_turn_idx,
                                                    aurry_agent::ToolApprovalDecision::SaveAsNewTable(
                                                        fork_name.clone(),
                                                    ),
                                                    cx,
                                                );
                                            }))
                                            .child("另存新表"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("hud-appr-reject")
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(pal.glass_pill)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_muted)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_tool_approval(
                                                appr_turn_idx,
                                                aurry_agent::ToolApprovalDecision::Reject(None),
                                                cx,
                                            );
                                        }))
                                        .child("拒绝"),
                                ),
                        ),
                )
            })
            })
            // 0.5. 动态情境灵光悬浮条（仅在完全展开尾段淡入，避免收放过程抖动）
            .when(!contextual_chips.is_empty() && chips_alpha > 0.02, |el| {
                el.child(
                    div()
                        .opacity(chips_alpha)
                        .max_w(capsule_width)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(px(6.5))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(contextual_chips.into_iter().enumerate().map(|(i, chip)| {
                            let run_prompt = chip.prompt.clone();
                            let tip_prompt = chip.prompt.clone();
                            let chip_tint = if is_ai_sourced {
                                pal.pulse
                            } else if chip.local_fast_path {
                                pal.accent
                            } else {
                                pal.pulse
                            };
                            div()
                                .id(("hud-ctx-chip", i))
                                .occlude()
                                .cursor_pointer()
                                .h(px(27.0))
                                .px(px(11.5))
                                .rounded_full()
                                .bg(pal.glass_panel_soft)
                                .border_1()
                                .border_color(if is_ai_sourced {
                                    pal.pulse.opacity(0.36)
                                } else {
                                    pal.glass_border
                                })
                                .shadow(pal.popover_shadow())
                                .hover(move |s| {
                                    s.border_color(chip_tint.opacity(0.75))
                                        .bg(pal.glass_panel)
                                        .text_color(pal.ink_primary)
                                })
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!("点击立即执行：{}", tip_prompt))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.handle_omni_submit(&run_prompt, win, cx);
                                }))
                                .child(vec_icon(IconName::Sparkles, 11.0, chip_tint))
                                .child(chip.label)
                        }))
                        .when(can_ai_suggest, |bar| {
                            bar.child(
                                div()
                                    .id("hud-ai-suggest-refresh")
                                    .occlude()
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(if ai_suggest_loading { 10.5 } else { 9.0 }))
                                    .rounded_full()
                                    .bg(if is_ai_sourced {
                                        pal.pulse_soft
                                    } else {
                                        pal.glass_panel_soft
                                    })
                                    .border_1()
                                    .border_color(if is_ai_sourced {
                                        pal.pulse_border
                                    } else {
                                        pal.glass_border
                                    })
                                    .shadow(pal.popover_shadow())
                                    .hover(|s| {
                                        s.border_color(pal.pulse).bg(pal.glass_panel)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(if is_ai_sourced {
                                            "当前为大模型动态建议 · 点击换一批"
                                        } else {
                                            "调用已配置大模型生成定制分析建议"
                                        })
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_ai_suggestions(true, cx);
                                    }))
                                    .child(vec_icon(
                                        IconName::RefreshCw,
                                        10.5,
                                        if ai_suggest_loading || is_ai_sourced {
                                            pal.pulse
                                        } else {
                                            pal.ink_muted
                                        },
                                    ))
                                    .when(ai_suggest_loading, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.pulse)
                                                .child("推演建议…"),
                                        )
                                    })
                                    .when(!ai_suggest_loading && is_ai_sourced, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.pulse)
                                                .child("AI 灵光"),
                                        )
                                    }),
                            )
                        }),
                )
            })
            // 1. 瞬态中文轻回执微标
            .when_some(self.status_toast.clone(), |el, msg| {
                el.child(
                    div()
                        .id("hud-ephemeral-toast")
                        .occlude()
                        .cursor_pointer()
                        .max_w(px(540.0))
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(pal.glass_hud)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.accent_border)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.status_toast = None;
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(ts.micro)
                        .text_color(pal.ink_primary)
                        .child(div().size(px(5.5)).rounded_full().bg(pal.accent))
                        .child(div().overflow_hidden().child(msg))
                        .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                )
            })
            // 1.5. 个人 `/口令`、0 Token Python 配方与内置斜杠指令雷达浮窗
            .when_some(slash_query, |el, q_str| {
                // `(trigger, preview_desc, badge_kind: 0=内置, 1=AI口令, 2=PY配方)`
                let mut entries: Vec<(String, String, u8)> = self
                    .snapshot
                    .procedural_skills
                    .iter()
                    .map(|s| {
                        let is_py = s.kind == aurry_proto::SkillKind::PythonRecipe;
                        let preview = if is_py {
                            s.description.clone()
                        } else {
                            s.prompt_template.clone()
                        };
                        (s.trigger.clone(), preview, if is_py { 2 } else { 1 })
                    })
                    .collect();
                entries.extend([
                    ("/import".to_string(), "打开本地表格或文件夹导入".to_string(), 0),
                    ("/paste".to_string(), "从剪贴板直接粘贴导入表格".to_string(), 0),
                    ("/demo".to_string(), "载入中文示例数据集".to_string(), 0),
                    ("/dark".to_string(), "切换至深空黑曜主题".to_string(), 0),
                    ("/light".to_string(), "切换至极地钛白主题".to_string(), 0),
                ]);
                let matched: Vec<_> = entries
                    .into_iter()
                    .filter(|(trig, desc, _)| {
                        q_str.is_empty()
                            || trig.to_lowercase().contains(&q_str)
                            || desc.to_lowercase().contains(&q_str)
                    })
                    .take(8)
                    .collect();
                if matched.is_empty() {
                    return el;
                }
                el.child(
                    div()
                        .id("scifi-slash-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(13.0))
                        .bg(pal.glass_hud)
                        .shadow(pal.hud_glow_shadow(true))
                        .border_1()
                        .border_color(pal.pulse_border)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(div().w_full().h(px(1.5)).bg(pal.pulse))
                        .child(
                            div()
                                .p(px(6.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(matched.into_iter().enumerate().map(
                                    |(i, (trig, desc, badge_kind))| {
                                        let trig_run = trig.clone();
                                        let (badge_bg, badge_fg, badge_txt) = match badge_kind {
                                            2 => (pal.pulse_soft, pal.pulse, "PY 配方"),
                                            1 => (pal.accent_soft, pal.accent, "AI 口令"),
                                            _ => (pal.surface_subtle, pal.ink_muted, "内置"),
                                        };
                                        div()
                                            .id(("slash-radar-item", i))
                                            .cursor_pointer()
                                            .px(px(10.0))
                                            .py(px(6.5))
                                            .rounded(px(8.0))
                                            .hover(|s| s.bg(pal.pulse_soft))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.omni_input.update(cx, |st, cx| {
                                                    st.set_value("", win, cx);
                                                });
                                                this.handle_omni_submit(&trig_run, win, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .px(px(5.5))
                                                            .py(px(1.5))
                                                            .rounded(px(4.0))
                                                            .bg(badge_bg)
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(badge_fg)
                                                            .child(badge_txt),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(mono_font_family())
                                                            .text_size(ts.body)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(trig),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .max_w(px(360.0))
                                                    .overflow_hidden()
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child(desc),
                                            )
                                    },
                                )),
                        ),
                )
            })
            // 2. 科幻全息 `@` 拼音/库表索引雷达浮窗
            .when_some(at_query, |el, (at_byte_pos, q_str)| {
                let matches: Vec<_> = self
                    .snapshot
                    .completions
                    .iter()
                    .filter(|c| {
                        matches_pinyin_query(
                            &c.display_name,
                            &c.pinyin_initials,
                            &c.pinyin_full,
                            &q_str,
                        )
                    })
                    .take(7)
                    .cloned()
                    .collect();

                if matches.is_empty() {
                    return el;
                }

                el.child(
                    div()
                        .id("scifi-at-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(13.0))
                        .bg(pal.glass_hud)
                        .shadow(pal.hud_glow_shadow(true))
                        .border_1()
                        .border_color(pal.accent_border)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(div().w_full().h(px(1.5)).bg(pal.accent))
                        .child(
                            div()
                                .px(px(14.0))
                                .py(px(7.0))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .child(if q_str.is_empty() {
                                            "引用数据表与字段（支持拼音首字母）".to_string()
                                        } else {
                                            format!("匹配 @{}", q_str)
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_faint)
                                        .child(format!("{} 项", matches.len())),
                                ),
                        )
                        .child(
                            div()
                                .p(px(6.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(matches.into_iter().enumerate().map(|(i, item)| {
                                    let (icon, kind_tag, tag_col) = match item.kind {
                                        CompletionKind::Table => {
                                            (IconName::Table2, "表", pal.accent)
                                        }
                                        CompletionKind::Column => {
                                            (IconName::Columns3, "列", pal.pulse)
                                        }
                                        CompletionKind::Schema => {
                                            (IconName::Layers, "区", pal.jade_ok)
                                        }
                                    };
                                    let prefix_keep = raw_val[..at_byte_pos].to_string();
                                    let is_sql_mode =
                                        ["select ", "update ", "delete ", "from ", "where "]
                                            .iter()
                                            .any(|kw| prefix_keep.to_ascii_lowercase().contains(kw));
                                    let replacement = if is_sql_mode {
                                        item.insert_sql.clone()
                                    } else {
                                        format!("@{}", item.display_name)
                                    };

                                    div()
                                        .id(("scifi-at-item", i))
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(6.5))
                                        .rounded(px(8.0))
                                        .hover(|s| s.bg(pal.accent_soft))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            let next_text =
                                                format!("{}{} ", prefix_keep, replacement);
                                            this.omni_input.update(cx, |st, cx| {
                                                st.set_value(next_text, win, cx);
                                                st.focus(win, cx);
                                            });
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.5))
                                                .child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.5))
                                                        .rounded(px(4.0))
                                                        .bg(pal.surface_subtle)
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(tag_col)
                                                        .child(kind_tag),
                                                )
                                                .child(vec_icon(icon, 13.0, tag_col))
                                                .child(
                                                    div()
                                                        .text_size(ts.body)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.ink_primary)
                                                        .child(item.display_name),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(mono_font_family())
                                                        .text_size(ts.micro)
                                                        .text_color(pal.accent)
                                                        .child(format!("@{}", item.pinyin_initials)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_muted)
                                                .child(item.context_hint),
                                        )
                                })),
                        ),
                )
            })
            // 3. 单行/多行自生长悬浮指令舱本体（平滑变形成 Apple Pencil 贴边悬浮球）
            .child(
                div()
                    .id("aurry-floating-agent-hud")
                    .occlude()
                    .w(px(cur_w))
                    .min_h(px(46.0))
                    .rounded(px(cur_radius))
                    .bg(pal.glass_hud)
                    .shadow(pal.hud_glow_shadow(is_multiline || has_input || show_tucked_orb))
                    .border_1()
                    .border_color(if is_multiline {
                        pal.accent
                    } else if has_input || (show_tucked_orb && is_streaming) {
                        pal.accent_border
                    } else {
                        pal.border_strong
                    })
                    .overflow_hidden()
                    .relative()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(show_tucked_orb, |d| {
                        d.cursor_pointer().on_click(cx.listener(|this, _, win, cx| {
                            this.expand_floating_hud(cx);
                            this.omni_input.update(cx, |s, cx| s.focus(win, cx));
                        }))
                    })
                    .flex()
                    .flex_col()
                    // 收起态：Apple Pencil 极简贴边悬浮圆球 / 流式推演胶囊
                    .when(show_tucked_orb, |el| {
                        el.child(
                            div()
                                .id("hud-tucked-orb")
                                .absolute()
                                .inset_0()
                                .opacity(orb_alpha)
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(6.5))
                                .tooltip(|w, cx| {
                                    Tooltip::new("悬停或点击展开 AI 指令舱 (⌘K)").build(w, cx)
                                })
                                .child(
                                    div()
                                        .relative()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(vec_icon(
                                            IconName::Sparkles,
                                            17.0,
                                            if is_streaming { pal.pulse } else { pal.accent },
                                        ))
                                        .when(is_streaming, |ic| {
                                            ic.child(
                                                div()
                                                    .absolute()
                                                    .top(px(-2.0))
                                                    .right(px(-3.0))
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(pal.jade_ok),
                                            )
                                        }),
                                )
                                .when(is_streaming, |row| {
                                    row.child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child("推演中…"),
                                    )
                                }),
                        )
                    })
                    .when(show_expanded_chrome, |el| {
                        el.child(
                            div()
                                .w_full()
                                .opacity(full_alpha)
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(1.0))
                                        .bg(if is_multiline || has_input {
                                            pal.accent
                                        } else {
                                            pal.specular_top
                                        }),
                                )
                                // 多行展开态顶部提示条
                                .when(is_multiline, |el| {
                                    el.child(
                                        div()
                                            .px(px(14.0))
                                            .py(px(5.0))
                                            .border_b_1()
                                            .border_color(pal.hairline)
                                            .bg(pal.accent_soft)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(ts.micro)
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .text_color(pal.accent)
                                                    .child(
                                                        div()
                                                            .size(px(5.0))
                                                            .rounded_full()
                                                            .bg(pal.accent),
                                                    )
                                                    .child("多行指令模式"),
                                            )
                                            .child(
                                                div()
                                                    .text_color(pal.ink_muted)
                                                    .child("Shift + 回车换行 · 回车发送"),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .pl(px(11.0))
                                        .pr(px(9.0))
                                        .py(px(7.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.5))
                                        // 左侧上下文锚点
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(px(7.0))
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .flex()
                                                .items_center()
                                                .gap(px(5.5))
                                                .child(vec_icon(IconName::Orbit, 12.5, pal.accent))
                                                .child(
                                                    div()
                                                        .max_w(px(116.0))
                                                        .overflow_hidden()
                                                        .text_size(ts.micro)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.accent)
                                                        .child(ctx_anchor),
                                                ),
                                        )
                                        // 单行起步、自动多行生长输入域
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_color(pal.ink_primary)
                                                .child(
                                                    Textarea::new(&self.omni_input)
                                                        .appearance(false)
                                                        .bordered(false),
                                                ),
                                        )
                                        // 快捷 @ 索引触发键
                                        .child(
                                            div()
                                                .id("hud-at-trigger")
                                                .cursor_pointer()
                                                .size(px(27.0))
                                                .rounded(px(6.5))
                                                .bg(pal.surface_subtle)
                                                .border_1()
                                                .border_color(pal.border)
                                                .hover(|s| {
                                                    s.border_color(pal.accent_border)
                                                        .bg(pal.accent_soft)
                                                })
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("引用数据表或字段 (@)")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    let cur =
                                                        this.omni_input.read(cx).value().to_string();
                                                    let next = if cur.ends_with('@') {
                                                        cur
                                                    } else {
                                                        format!("{}@", cur)
                                                    };
                                                    this.omni_input.update(cx, |st, cx| {
                                                        st.set_value(next, win, cx);
                                                        st.focus(win, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    IconName::AtSign,
                                                    12.5,
                                                    pal.ink_secondary,
                                                )),
                                        )
                                        // Apple Pencil 自动收起 / 固定常展切换键（非沉浸态显示）
                                        .when(!in_agent_space, |row| {
                                            row.child(
                                                div()
                                                    .id("hud-pin-toggle")
                                                    .cursor_pointer()
                                                    .size(px(27.0))
                                                    .rounded(px(6.5))
                                                    .border_1()
                                                    .when(is_pinned, |d| {
                                                        d.bg(pal.accent_soft)
                                                            .border_color(pal.accent_border)
                                                    })
                                                    .when(!is_pinned, |d| {
                                                        d.bg(pal.surface_subtle)
                                                            .border_color(pal.border)
                                                            .hover(|s| {
                                                                s.border_color(pal.accent_border)
                                                                    .bg(pal.accent_soft)
                                                            })
                                                    })
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(if is_pinned {
                                                            "已固定悬浮窗（点击恢复自动贴边收起）"
                                                        } else {
                                                            "空闲自动贴边收起中（点击固定常展）"
                                                        })
                                                        .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.agent.hud_motion.pinned =
                                                            !this.agent.hud_motion.pinned;
                                                        if !this.agent.hud_motion.pinned {
                                                            this.schedule_floating_hud_auto_retract(
                                                                cx,
                                                            );
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::Pin,
                                                        12.0,
                                                        if is_pinned {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_muted
                                                        },
                                                    )),
                                            )
                                        })
                                        // 自然内嵌在指令舱右侧的「悬浮 ⇄ 全屏沉浸模式」折跃开关（⌘J）
                                        .child(
                                            div()
                                                .id("hud-immersive-toggle")
                                                .cursor_pointer()
                                                .size(px(27.0))
                                                .rounded(px(6.5))
                                                .border_1()
                                                .when(in_agent_space, |d| {
                                                    d.bg(pal.pulse).border_color(pal.pulse)
                                                })
                                                .when(!in_agent_space, |d| {
                                                    d.bg(pal.pulse_soft)
                                                        .border_color(pal.pulse_border)
                                                        .hover(|s| {
                                                            s.bg(pal.accent_soft)
                                                                .border_color(pal.accent_border)
                                                        })
                                                })
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(if in_agent_space {
                                                        "收起为悬浮对话框 (⌘J)"
                                                    } else {
                                                        "展开全屏沉浸对话 (⌘J)"
                                                    })
                                                    .build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.toggle_immersive_agent_mode(win, cx);
                                                }))
                                                .child(vec_icon(
                                                    if in_agent_space {
                                                        IconName::Minimize2
                                                    } else {
                                                        IconName::Maximize2
                                                    },
                                                    12.5,
                                                    if in_agent_space {
                                                        gpui_kit::white()
                                                    } else {
                                                        pal.pulse
                                                    },
                                                )),
                                        )
                                        // 发送键 / 流式推理中切换为停止键
                                        .child(if is_streaming {
                                            div()
                                                .id("hud-stop-stream-btn")
                                                .cursor_pointer()
                                                .size(px(27.0))
                                                .rounded(px(6.5))
                                                .bg(pal.cinnabar_soft)
                                                .border_1()
                                                .border_color(pal.cinnabar_danger)
                                                .hover(|s| s.opacity(0.85))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("停止生成").build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stop_active_agent_stream(cx);
                                                }))
                                                .child(
                                                    div()
                                                        .size(px(9.0))
                                                        .rounded(px(2.0))
                                                        .bg(pal.cinnabar_danger),
                                                )
                                                .into_any_element()
                                        } else {
                                            div()
                                                .id("hud-send-btn")
                                                .cursor_pointer()
                                                .size(px(27.0))
                                                .rounded(px(6.5))
                                                .bg(if has_input {
                                                    pal.accent
                                                } else {
                                                    pal.surface_subtle
                                                })
                                                .border_1()
                                                .border_color(if has_input {
                                                    pal.accent
                                                } else {
                                                    pal.border
                                                })
                                                .hover(|s| s.opacity(0.9))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("发送指令 (回车)").build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    let raw =
                                                        this.omni_input.read(cx).value().to_string();
                                                    let trimmed = raw.trim().to_string();
                                                    if !trimmed.is_empty() {
                                                        this.omni_input.update(cx, |s, cx| {
                                                            s.set_value("", win, cx);
                                                        });
                                                        this.handle_omni_submit(&trimmed, win, cx);
                                                    }
                                                }))
                                                .child(vec_icon(
                                                    IconName::ArrowUp,
                                                    13.0,
                                                    if has_input {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.ink_muted
                                                    },
                                                ))
                                                .into_any_element()
                                        }),
                                ),
                        )
                    }),
            )
    }

    /// 悬浮态实时流式对话伴生舱（重塑为通透悬浮毛玻璃形态：顶部光谱微光 + 智能跟随滚动 + 博物馆级 Markdown + 步骤/图表直达）
    fn render_floating_agent_reply_card(
        &self,
        width: Pixels,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(turn) = self.agent.agent_turns.last().cloned() else {
            return div().into_any_element();
        };
        let has_pending_mut = self.snapshot.pending_mutation.is_some();
        let show_l2 = turn.pending_l2.is_some() && has_pending_mut;
        let step_n = turn.execution_steps.len();
        let chart_n = turn
            .execution_steps
            .iter()
            .map(|s| s.charts.len())
            .sum::<usize>()
            .max(usize::from(turn.chart.is_some()));
        let has_artifacts = step_n > 0 || turn.artifact.is_some() || turn.chart.is_some();
        let response_copy = turn.response.clone();
        let chat_px = (self.snapshot.settings.chat_font_size - 0.5).clamp(12.0, 18.0);
        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let accent_glow = if turn.is_streaming {
            pal.pulse
        } else if turn.error.is_some() {
            pal.amber_warn
        } else {
            pal.accent
        };

        div()
            .id("hud-floating-agent-reply")
            .occlude()
            .relative()
            .w(width)
            .max_h(px(388.0))
            .rounded(px(16.0))
            .bg(pal.glass_panel)
            .shadow(pal.glass_panel_shadow(Some(accent_glow)))
            .border_1()
            .border_color(if turn.is_streaming {
                pal.pulse_border
            } else {
                pal.glass_border
            })
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            // 顶部 1.5px 光谱微光丝
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(28.0))
                    .right(px(28.0))
                    .h(px(1.5))
                    .rounded_full()
                    .bg(accent_glow.opacity(0.62)),
            )
            // 顶部精工状态栏
            .child(
                div()
                    .px(px(15.0))
                    .py(px(9.5))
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
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(if turn.is_streaming {
                                        pal.pulse
                                    } else if turn.error.is_some() {
                                        pal.amber_warn
                                    } else {
                                        pal.jade_ok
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(turn.prompt.clone()),
                            )
                            .when(has_artifacts, |d| {
                                d.child(
                                    div()
                                        .id("hud-reply-jump-steps")
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .px(px(7.5))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .hover(|s| s.opacity(0.86))
                                        .font_features(tabular_nums())
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.agent.agent_floating_bubble_open = false;
                                            this.agent.agent_right_pane_open = true;
                                            this.agent.agent_right_tab = AgentRightTab::Artifacts;
                                            this.toggle_immersive_agent_mode(win, cx);
                                        }))
                                        .child(if chart_n > 0 {
                                            format!("{} 步 · {} 图表", step_n.max(1), chart_n)
                                        } else {
                                            format!("{} 步产物", step_n.max(1))
                                        }),
                                )
                            })
                            .when_some(turn.airlock_badge, |d, (fpe_n, ent_n, pos)| {
                                if pos == SecurityPosture::PublicAirlock && (fpe_n > 0 || ent_n > 0)
                                {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(pal.jade_soft)
                                            .border_1()
                                            .border_color(pal.jade_ok.opacity(0.35))
                                            .text_size(px(9.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.jade_ok)
                                            .child(format!("脱敏 FF1×{} 代号×{}", fpe_n, ent_n)),
                                    )
                                } else {
                                    d
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .when(!response_copy.trim().is_empty(), |row| {
                                let cp = response_copy.clone();
                                row.child(
                                    div()
                                        .id("hud-reply-copy-btn")
                                        .cursor_pointer()
                                        .size(px(24.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(|window, cx| Tooltip::new("复制回复全文").build(window, cx))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                cp.clone(),
                                            ));
                                            this.show_ephemeral_toast("已复制回复全文", cx);
                                        }))
                                        .child(vec_icon(IconName::Copy, 11.5, pal.ink_muted)),
                                )
                            })
                            .child(
                                div()
                                    .id("hud-reply-expand-full")
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.pulse)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.agent.agent_floating_bubble_open = false;
                                        this.toggle_immersive_agent_mode(win, cx);
                                    }))
                                    .child(vec_icon(IconName::Maximize2, 10.0, pal.pulse))
                                    .child("沉浸空间"),
                            )
                            .child(
                                div()
                                    .id("hud-reply-close")
                                    .cursor_pointer()
                                    .size(px(24.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| Tooltip::new("收起浮窗").build(window, cx))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.agent.agent_floating_bubble_open = false;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                            ),
                    ),
            )
            // 智能跟随可滚动内容体（直接绑定持久化 hud_reply_scroll_handle）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("hud-reply-scroll-area")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.agent.hud_reply_scroll_handle)
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                this.on_hud_reply_wheel(ev, cx);
                            }))
                            .px(px(16.0))
                            .py(px(12.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .when(!turn.traces.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(5.5))
                                        .children(turn.traces.iter().enumerate().map(|(ti, tr)| {
                                            let (col, bg) = match tr.status {
                                                TraceStatus::Running => (pal.accent, pal.accent_soft),
                                                TraceStatus::Done => (pal.jade_ok, pal.jade_soft),
                                                TraceStatus::Info => (pal.pulse, pal.pulse_soft),
                                                TraceStatus::Error => {
                                                    (pal.cinnabar_danger, pal.cinnabar_soft)
                                                }
                                            };
                                            div()
                                                .id(("hud-trace-pill", ti))
                                                .cursor_pointer()
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .rounded_full()
                                                .bg(bg)
                                                .border_1()
                                                .border_color(col.opacity(0.28))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(4.5))
                                                .text_size(px(10.0))
                                                .text_color(col)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.agent.agent_floating_bubble_open = false;
                                                    this.agent.agent_right_pane_open = true;
                                                    this.agent.agent_right_tab = AgentRightTab::Artifacts;
                                                    this.agent.selected_artifact_step
                                                        .insert(turn.id, Some(ti));
                                                    this.toggle_immersive_agent_mode(win, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .size(px(4.5))
                                                        .rounded_full()
                                                        .bg(col),
                                                )
                                                .child(format!("#{} {} · {}", ti + 1, tr.code, tr.detail))
                                        })),
                                )
                            })
                            .when(turn.is_streaming && turn.response.trim().is_empty(), |el| {
                                let status_line = if turn.thinking.trim().is_empty() {
                                    "正在分析数据结构并规划操作…".to_string()
                                } else {
                                    let tail: String = turn
                                        .thinking
                                        .replace('\n', " ")
                                        .chars()
                                        .rev()
                                        .take(64)
                                        .collect::<Vec<_>>()
                                        .into_iter()
                                        .rev()
                                        .collect();
                                    format!("深度推演中：{}", tail)
                                };
                                el.child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(ts.caption)
                                        .text_color(pal.pulse)
                                        .child(status_line),
                                )
                            })
                            .when(!turn.response.trim().is_empty(), |el| {
                                el.child(render_editorial_markdown(
                                    ("hud-reply-md", turn.id),
                                    &turn.response,
                                    turn.is_streaming,
                                    chat_px,
                                    pal,
                                    code_font.clone(),
                                    cx.entity(),
                                ))
                            })
                            .when_some(turn.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .px(px(11.0))
                                        .py(px(8.0))
                                        .rounded(px(9.0))
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn.opacity(0.45))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_primary)
                                                .child(err),
                                        )
                                        .child(
                                            div()
                                                .id("hud-reply-open-prefs")
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.5))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.agent.agent_floating_bubble_open = false;
                                                    this.open_preferences_section(
                                                        crate::workspace::ControlSection::Assistant,
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("智能助手设置"),
                                        ),
                                )
                            })
                            .when(show_l2, |el| {
                                let (tbl_nm, _, affected) =
                                    turn.pending_l2.clone().unwrap_or_default();
                                el.child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(pal.amber_warn)
                                                .child(format!(
                                                    "{} 待生效 ({} 行)：",
                                                    tbl_nm, affected
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("hud-l2-ok")
                                                .cursor_pointer()
                                                .px(px(10.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.jade_ok)
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.jade_fg)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::CommitPendingMutation,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                    this.show_ephemeral_toast("修改已生效", cx);
                                                }))
                                                .child("确认生效"),
                                        )
                                        .child(
                                            div()
                                                .id("hud-l2-cancel")
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_muted)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::CancelPendingMutation,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("放弃"),
                                        ),
                                )
                            })
                            .when(!turn.tweaks.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .children(turn.tweaks.iter().enumerate().map(|(ti, tw)| {
                                            let rerun = tw.rerun_prompt.clone();
                                            div()
                                                .id(("hud-tweak-chip", ti))
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.88))
                                                .text_size(px(10.5))
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.handle_omni_submit(&rerun, win, cx);
                                                }))
                                                .child(format!(
                                                    "{}: {} ⇄ {}",
                                                    tw.label, tw.current_value, tw.next_label
                                                ))
                                        })),
                                )
                            }),
                    )
                    .child(Scrollbar::vertical(&self.agent.hud_reply_scroll_handle)),
            )
            .into_any_element()
    }

    /// v4.5 锚定于智能对话框正上方的高质感交互决策问询卡（自动折行绝不溢出 · 序号方案行 · 兼容下方直接键入自定义答复）
    fn render_floating_user_decision_card(
        &self,
        turn_idx: usize,
        dec: crate::agent_view::PendingUserDecision,
        capsule_width: Pixels,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let question = dec.request.question.clone();
        let hint = dec
            .request
            .context_hint
            .clone()
            .filter(|h| !h.trim().is_empty());
        let options = dec.request.options.clone();
        let allow_custom = dec.request.allow_custom;

        div()
            .id("hud-decision-dock-card")
            .occlude()
            .w(capsule_width)
            .max_h(px(340.0))
            .rounded(px(16.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.accent_border)
            .shadow(pal.popover_shadow())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            // 顶部极光细线
            .child(
                div()
                    .w_full()
                    .h(px(2.0))
                    .bg(pal.accent.opacity(0.72)),
            )
            .child(
                div()
                    .id("hud-decision-scroll-body")
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    // 顶标行：左侧精工状态徽章 + 右侧极轻自定义提示
                    .child(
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
                                    .gap(px(5.5))
                                    .px(px(8.5))
                                    .py(px(2.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(vec_icon(IconName::Sparkles, 11.0, pal.accent))
                                    .child("请确认处理方案"),
                            )
                            .when(allow_custom, |d| {
                                d.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_faint)
                                        .child("点选下方方案，或直接在输入框键入自定义要求"),
                                )
                            }),
                    )
                    // 核心问题文本（独立块级容器，完整自动换行绝不裁切）
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(13.5))
                            .line_height(relative(1.52))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(question),
                    )
                    // 可选背景提示（柔和次级信息，自动折行）
                    .when_some(hint, |d, h| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .px(px(10.0))
                                .py(px(6.5))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .text_size(px(11.5))
                                .line_height(relative(1.48))
                                .text_color(pal.ink_muted)
                                .child(h),
                        )
                    })
                    // 全宽序号方案列表（Linear / Raycast 质感）
                    .when(!options.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .children(options.into_iter().enumerate().map(|(oi, opt)| {
                                    let lbl = opt.label.clone();
                                    let desc = opt
                                        .description
                                        .clone()
                                        .filter(|s| !s.trim().is_empty());
                                    let is_rec = opt.recommended;
                                    let send_choice = lbl.clone();
                                    div()
                                        .id(("dock-ask-opt", turn_idx * 32 + oi))
                                        .cursor_pointer()
                                        .w_full()
                                        .px(px(11.0))
                                        .py(px(8.5))
                                        .rounded(px(10.0))
                                        .bg(if is_rec {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .border_color(if is_rec {
                                            pal.accent_border
                                        } else {
                                            pal.border
                                        })
                                        .hover(|s| {
                                            let hov_bg = pal.dock_item_hover();
                                            s.border_color(pal.accent).bg(hov_bg)
                                        })
                                        .flex()
                                        .items_start()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_user_decision(
                                                turn_idx,
                                                send_choice.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .mt(px(1.0))
                                                .flex_shrink_0()
                                                .size(px(20.0))
                                                .rounded(px(6.0))
                                                .bg(if is_rec {
                                                    pal.accent
                                                } else {
                                                    pal.surface
                                                })
                                                .border_1()
                                                .border_color(if is_rec {
                                                    pal.accent
                                                } else {
                                                    pal.border_strong
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .font_family(mono_font_family())
                                                .font_features(tabular_nums())
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_rec {
                                                    pal.accent_fg
                                                } else {
                                                    pal.ink_secondary
                                                })
                                                .child(format!("{}", oi + 1)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.5))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(
                                                            div()
                                                                .text_size(ts.caption)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.ink_primary)
                                                                .child(lbl),
                                                        )
                                                        .when(is_rec, |b| {
                                                            b.child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .px(px(6.0))
                                                                    .py(px(1.0))
                                                                    .rounded_full()
                                                                    .bg(pal.accent)
                                                                    .text_size(px(9.5))
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(pal.accent_fg)
                                                                    .child("推荐"),
                                                            )
                                                        }),
                                                )
                                                .when_some(desc, |b, dtxt| {
                                                    b.child(
                                                        div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_size(px(11.5))
                                                            .line_height(relative(1.45))
                                                            .text_color(pal.ink_muted)
                                                            .child(dtxt),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .mt(px(3.0))
                                                .flex_shrink_0()
                                                .child(vec_icon(
                                                    IconName::ArrowRight,
                                                    13.0,
                                                    if is_rec {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                )),
                                        )
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// 精密数据库切换浮窗
    pub(crate) fn render_db_switcher_sheet(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let has_tables = !self.snapshot.folio_cards.is_empty();
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .id("db-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.db_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("db-menu-card")
                    .occlude()
                    .absolute()
                    .top(px(46.0))
                    .left(px(86.0))
                    .w(px(296.0))
                    .p(px(8.0))
                    .rounded(px(12.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(is_mem && has_tables, |el| {
                        el.child(self.render_menu_row(
                            "menu-save-mem-db",
                            IconName::Save,
                            pal.accent,
                            "落盘保存为用户库…",
                            true,
                            pal,
                            ts,
                            cx,
                            |this, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_save_memory_db(false, win, cx);
                            },
                        ))
                    })
                    .child(self.render_menu_row(
                        "menu-open-mem",
                        IconName::Orbit,
                        pal.accent,
                        "新建空白内存工作台",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.apply_action(
                                WorkbenchAction::OpenMemoryWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-create-user-db",
                        IconName::DatabasePlus,
                        pal.jade_ok,
                        "新建本地数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(true, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-open-user-db",
                        IconName::FolderOpen,
                        pal.ink_secondary,
                        "打开本地数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(false, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-attach-ref-db",
                        IconName::Link2,
                        pal.ink_secondary,
                        "挂载协同数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_attach_external(win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-seed-demo",
                        IconName::Sparkles,
                        pal.pulse,
                        "载入示例数据集",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.apply_action(
                                WorkbenchAction::SeedSampleAuditWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    // Phase 3：多 `.duckdb` 协同工作区管理器（展示全部已挂载库，支持一键切换 只读/读写 与 卸载）
                    .when(!self.snapshot.attached_databases.is_empty(), |el| {
                        let attached = self.snapshot.attached_databases.clone();
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(3.5))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_faint)
                                            .child(format!("已挂载协同库 ({})", attached.len())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(9.5))
                                            .text_color(pal.ink_faint)
                                            .child("跨库 SQL 直接联合查询"),
                                    ),
                            )
                            .children(attached.into_iter().enumerate().map(|(idx, db)| {
                                let alias_toggle = db.alias.clone();
                                let alias_detach = db.alias.clone();
                                let ro = db.read_only;
                                let path_hint = db
                                    .path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("外部库")
                                    .to_string();
                                div()
                                    .id(("menu-attached-db", idx))
                                    .px(px(9.0))
                                    .py(px(6.5))
                                    .rounded(px(7.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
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
                                                    .gap(px(5.5))
                                                    .child(vec_icon(
                                                        IconName::Link2,
                                                        11.5,
                                                        if ro { pal.accent } else { pal.amber_warn },
                                                    ))
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.ink_primary)
                                                            .child(db.alias),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .pl(px(17.0))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_faint)
                                                    .child(format!(
                                                        "{} · {} 张表",
                                                        path_hint, db.table_count
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .id(("menu-attached-mode", idx))
                                                    .cursor_pointer()
                                                    .px(px(6.5))
                                                    .py(px(2.0))
                                                    .rounded_full()
                                                    .bg(if ro {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.amber_soft
                                                    })
                                                    .border_1()
                                                    .border_color(if ro {
                                                        pal.accent_border
                                                    } else {
                                                        pal.amber_warn.opacity(0.45)
                                                    })
                                                    .hover(|s| s.opacity(0.85))
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if ro {
                                                        pal.accent
                                                    } else {
                                                        pal.amber_warn
                                                    })
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(if ro {
                                                            "当前只读挂载（点击切换为可读写模式）"
                                                        } else {
                                                            "当前读写挂载（点击切回安全只读模式）"
                                                        })
                                                        .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.apply_action(
                                                                WorkbenchAction::ToggleAttachedDatabaseMode {
                                                                    alias: alias_toggle.clone(),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(if ro { "只读" } else { "读写" }),
                                            )
                                            .child(
                                                div()
                                                    .id(("menu-attached-detach", idx))
                                                    .cursor_pointer()
                                                    .p(px(3.5))
                                                    .rounded_full()
                                                    .hover(|s| s.bg(pal.cinnabar_soft))
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("卸载此协同数据库")
                                                            .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.apply_action(
                                                                WorkbenchAction::DetachExternalDatabase {
                                                                    alias: alias_detach.clone(),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                            this.show_ephemeral_toast(
                                                                "已安全卸载协同数据库",
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(vec_icon(
                                                        IconName::X,
                                                        11.0,
                                                        pal.ink_muted,
                                                    )),
                                            ),
                                    )
                            }))
                    })
                    .when(!recents.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .children(recents.into_iter().enumerate().map(|(i, r)| {
                                let p = r.path.clone();
                                div()
                                    .id(("menu-recent", i))
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(7.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::OpenUserDatabase {
                                                path: p.clone(),
                                                create: false,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(vec_icon(
                                                IconName::Database,
                                                12.5,
                                                pal.jade_ok,
                                            ))
                                            .child(r.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child(format_warm_time(r.last_opened_ts)),
                                    )
                            }))
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_menu_row(
        &self,
        id: &'static str,
        icon: IconName,
        icon_color: Hsla,
        label: &'static str,
        highlighted: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(10.0))
            .py(px(7.5))
            .rounded(px(7.5))
            .when(highlighted, |d| {
                d.bg(pal.accent_soft)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent)
            })
            .when(!highlighted, |d| {
                d.text_color(pal.ink_primary)
                    .hover(|s| s.bg(pal.surface_hover))
            })
            .flex()
            .items_center()
            .gap(px(8.5))
            .text_size(ts.caption)
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(vec_icon(icon, 13.5, icon_color))
            .child(label)
    }

    /// 全屏暗场退场谢幕帷幕（全中文 · 大气利落）
    pub(crate) fn render_powerdown_curtain(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| !c.table_ref.is_external)
            .count();
        let ret_len = px(26.0);

        div()
            .id("powerdown-curtain-root")
            .occlude()
            .absolute()
            .inset_0()
            .bg(pal.scrim_strong())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .top(px(32.0))
                    .left(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .top(px(32.0))
                    .right(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.0))
                    .left(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.0))
                    .right(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .w(px(520.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(26.0))
                    .child(
                        div()
                            .size(px(54.0))
                            .rounded(px(15.0))
                            .bg(pal.amber_soft)
                            .border_1()
                            .border_color(pal.amber_warn)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(vec_icon(IconName::Power, 22.0, pal.amber_warn)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.amber_warn)
                                    .child(format!("内存工作台中尚有 {} 张未落盘的数据表", count)),
                            )
                            .child(
                                div()
                                    .text_size(ts.hero_xl)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("结束本次内存会话"),
                            ),
                    )
                    .child(div().w(px(150.0)).h(px(1.0)).bg(pal.border_strong))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .id("save-before-exit-btn")
                                    .cursor_pointer()
                                    .px(px(20.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.pick_and_save_memory_db(true, win, cx);
                                    }))
                                    .child(vec_icon(IconName::Save, 14.5, pal.accent_fg))
                                    .child("落盘保存"),
                            )
                            .child(
                                div()
                                    .id("wipe-and-exit-btn")
                                    .cursor_pointer()
                                    .px(px(20.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.cinnabar_soft)
                                    .border_1()
                                    .border_color(pal.cinnabar_danger)
                                    .hover(|s| s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.cinnabar_danger)
                                    .on_click(cx.listener(|this, _, win, _cx| {
                                        *this.allow_immediate_close.lock() = true;
                                        this.kernel.shutdown_graceful();
                                        win.remove_window();
                                    }))
                                    .child("销毁并退出"),
                            )
                            .child(
                                div()
                                    .id("stay-btn")
                                    .cursor_pointer()
                                    .px(px(18.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.border_strong)
                                            .bg(pal.surface_hover)
                                            .text_color(pal.ink_primary)
                                    })
                                    .text_size(ts.body)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_confirm_open = false;
                                        cx.notify();
                                    }))
                                    .child("返回继续"),
                            ),
                    ),
            )
    }
}
