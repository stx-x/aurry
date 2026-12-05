//! 智能助手 · 交互式意图决策卡（`ask_user`）与高危操作/写改审批卡（`NeedToolApproval`）
//!
//! 设计原则：
//! - 对话流内原生内联呈现（确保滚屏与多会话切换永不丢失上下文）+ 离开对话页时在悬浮指令舱同步浮现提醒；
//! - 任何裁决（点选方案 / 批准生效 / 另存新表 / 拒绝取消）均通过 `oneshot` 频道实时唤醒挂起的 Agent 并留下不可变回执微标。

use aurry_agent::ToolApprovalDecision;
use aurry_proto::{SpatialStage, ToolRiskLevel, WorkbenchAction};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::{AgentTurnRecord, PendingToolApproval, PendingUserDecision};
use crate::ds::{radius, space};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 渲染单轮对话内联的「方案问询卡」与「高危/写改审批卡」（含已确认后的只读回执微标）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_inline_interaction_cards(
        &self,
        turn_idx: usize,
        turn_id: usize,
        turn: &AgentTurnRecord,
        has_pending_mut: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let decision_el: Option<AnyElement> = turn.pending_decision.as_ref().map(|dec| {
            self.render_inline_user_decision_card(turn_idx, turn_id, dec, pal, ts, cx)
        });

        let approval_el: Option<AnyElement> = if let Some(ref appr) = turn.pending_approval {
            Some(self.render_inline_tool_approval_card(turn_idx, turn_id, appr, pal, ts, cx))
        } else if turn.pending_l2.is_some() && has_pending_mut {
            // 兼容本地快捷 SQL 产生的 L2 预演（非 Agent oneshot 通道）
            let (tbl_nm, desc, affected) = turn.pending_l2.clone().unwrap_or_default();
            Some(self.render_legacy_l2_card(turn_id, tbl_nm, desc, affected, pal, ts, cx))
        } else {
            None
        };

        div()
            .flex()
            .flex_col()
            .gap(px(space::M))
            .when_some(decision_el, |el, c| el.child(c))
            .when_some(approval_el, |el, c| el.child(c))
            .into_any_element()
    }

    fn render_inline_user_decision_card(
        &self,
        turn_idx: usize,
        turn_id: usize,
        dec: &PendingUserDecision,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(ref chosen) = dec.answered_choice {
            return div()
                .ml(px(26.0))
                .flex()
                .items_center()
                .gap(px(space::S))
                .px(px(space::L - 2.0))
                .py(px(space::XS + 1.0))
                .rounded(px(radius::CONTROL + 2.0))
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border)
                .text_size(ts.micro)
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent)
                .child(vec_icon(IconName::Check, 11.5, pal.accent))
                .child(format!("已确认方案：{}", chosen))
                .into_any_element();
        }

        let live = dec.reply_tx.lock().is_some();
        if !live {
            return div().into_any_element();
        }

        let question = dec.request.question.clone();
        let hint = dec
            .request
            .context_hint
            .clone()
            .filter(|h| !h.trim().is_empty());
        let options = dec.request.options.clone();
        let allow_custom = dec.request.allow_custom;

        div()
            .id(("inline-decision-card", turn_id))
            .ml(px(26.0))
            .p(px(space::L + 2.0))
            .rounded(px(radius::CARD + 2.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.accent_border)
            .flex()
            .flex_col()
            .gap(px(space::M + 1.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(space::M))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(space::S))
                            .px(px(space::M))
                            .py(px(space::XXS))
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent)
                            .child(vec_icon(IconName::Sparkles, 11.0, pal.accent))
                            .child("等待你确认方案"),
                    )
                    .child(
                        div()
                            .id(("inline-dec-cancel", turn_id))
                            .cursor_pointer()
                            .px(px(space::M))
                            .py(px(space::XXS))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .hover(|s| s.border_color(pal.border_strong).text_color(pal.ink_primary))
                            .text_size(px(10.0))
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_pending_user_decision(turn_idx, cx);
                            }))
                            .child("跳过此问询"),
                    ),
            )
            .child(
                div()
                    .text_size(ts.body)
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.5))
                    .text_color(pal.ink_primary)
                    .child(question),
            )
            .when_some(hint, |el, h| {
                el.child(
                    div()
                        .px(px(space::M + 2.0))
                        .py(px(space::S))
                        .rounded(px(radius::CONTROL + 2.0))
                        .bg(pal.surface_subtle)
                        .text_size(ts.micro)
                        .line_height(relative(1.48))
                        .text_color(pal.ink_muted)
                        .child(h),
                )
            })
            .when(!options.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(space::S))
                        .children(options.into_iter().enumerate().map(|(oi, opt)| {
                            let send_choice = opt.label.clone();
                            let is_rec = opt.recommended;
                            div()
                                .id(("inline-dec-opt", turn_id * 32 + oi))
                                .cursor_pointer()
                                .px(px(space::L - 1.0))
                                .py(px(space::M))
                                .rounded(px(radius::CARD - 1.0))
                                .bg(if is_rec { pal.accent_soft } else { pal.surface_subtle })
                                .border_1()
                                .border_color(if is_rec { pal.accent_border } else { pal.border })
                                .hover(|s| s.border_color(pal.accent).bg(pal.surface_hover))
                                .flex()
                                .items_start()
                                .gap(px(space::M + 1.0))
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
                                        .size(px(19.0))
                                        .rounded(px(radius::CONTROL))
                                        .bg(if is_rec { pal.accent } else { pal.surface })
                                        .border_1()
                                        .border_color(if is_rec { pal.accent } else { pal.border_strong })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_rec { pal.accent_fg } else { pal.ink_secondary })
                                        .child(format!("{}", oi + 1)),
                                )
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
                                                .gap(px(space::S))
                                                .child(
                                                    div()
                                                        .text_size(ts.caption)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.ink_primary)
                                                        .child(opt.label),
                                                )
                                                .when(is_rec, |row| {
                                                    row.child(
                                                        div()
                                                            .px(px(space::S))
                                                            .py(px(1.0))
                                                            .rounded_full()
                                                            .bg(pal.accent)
                                                            .text_size(px(9.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.accent_fg)
                                                            .child("推荐"),
                                                    )
                                                }),
                                        )
                                        .when_some(
                                            opt.description.filter(|s| !s.trim().is_empty()),
                                            |col, desc| {
                                                col.child(
                                                    div()
                                                        .text_size(ts.micro)
                                                        .line_height(relative(1.45))
                                                        .text_color(pal.ink_muted)
                                                        .child(desc),
                                                )
                                            },
                                        ),
                                )
                        })),
                )
            })
            .when(allow_custom, |el| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(pal.ink_faint)
                        .child("点选上方方案，或直接在底部输入框输入自定义要求并回车即刻继续"),
                )
            })
            .into_any_element()
    }

    fn render_inline_tool_approval_card(
        &self,
        turn_idx: usize,
        turn_id: usize,
        appr: &PendingToolApproval,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(ref receipt) = appr.decision_receipt {
            let rejected = receipt.contains("拒绝");
            let tint = if rejected { pal.ink_muted } else { pal.jade_ok };
            let bg = if rejected { pal.surface_subtle } else { pal.jade_soft };
            let border = if rejected { pal.hairline } else { pal.jade_ok.opacity(0.38) };
            return div()
                .ml(px(26.0))
                .flex()
                .items_center()
                .gap(px(space::S))
                .px(px(space::L - 2.0))
                .py(px(space::XS + 1.0))
                .rounded(px(radius::CONTROL + 2.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_size(ts.micro)
                .font_weight(FontWeight::MEDIUM)
                .text_color(tint)
                .child(vec_icon(
                    if rejected { IconName::Close } else { IconName::ShieldCheck },
                    11.5,
                    tint,
                ))
                .child(format!("{} · {}", appr.request.title, receipt))
                .into_any_element();
        }

        if appr.reply_tx.lock().is_none() {
            return div().into_any_element();
        }

        let req = appr.request.clone();
        let is_high = req.risk == ToolRiskLevel::L2Destructive;
        let accent = if is_high { pal.amber_warn } else { pal.accent };
        let badge_bg = if is_high { pal.amber_soft } else { pal.accent_soft };
        let new_table_name = req
            .suggested_new_table
            .clone()
            .unwrap_or_else(|| format!("{}_修改版", req.target_label.as_deref().unwrap_or("结果表")));

        div()
            .id(("inline-approval-card", turn_id))
            .ml(px(26.0))
            .p(px(space::L + 2.0))
            .rounded(px(radius::CARD + 2.0))
            .bg(badge_bg)
            .border_1()
            .border_color(accent)
            .flex()
            .flex_col()
            .gap(px(space::M + 1.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(space::M))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(space::S))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(vec_icon(IconName::TriangleAlert, 13.5, accent))
                            .child(req.title),
                    )
                    .when_some(req.affected_rows, |row, n| {
                        row.child(
                            div()
                                .px(px(space::M))
                                .py(px(space::XXS))
                                .rounded_full()
                                .bg(pal.surface)
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(accent)
                                .child(format!("预计影响 {} 行", n)),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(ts.micro)
                    .line_height(relative(1.5))
                    .text_color(pal.ink_secondary)
                    .child(req.summary),
            )
            .when_some(req.preview_code.filter(|c| !c.trim().is_empty()), |el, code| {
                let clip: String = code.chars().take(280).collect();
                el.child(
                    div()
                        .px(px(space::M + 2.0))
                        .py(px(space::M))
                        .rounded(px(radius::CONTROL + 2.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.hairline)
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(relative(1.45))
                        .text_color(pal.ink_primary)
                        .child(clip),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(space::M))
                    .child(
                        div()
                            .id(("appr-approve-btn", turn_id))
                            .cursor_pointer()
                            .h(px(28.0))
                            .px(px(13.0))
                            .rounded_full()
                            .bg(pal.jade_ok)
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .gap(px(space::XS + 1.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.jade_fg)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_pending_tool_approval(
                                    turn_idx,
                                    ToolApprovalDecision::Approve,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::Check, 11.5, pal.jade_fg))
                            .child(if req.is_l2_mutation_preview { "确认生效" } else { "批准执行" }),
                    )
                    .when(req.is_l2_mutation_preview, |row| {
                        let fork_name = new_table_name.clone();
                        row.child(
                            div()
                                .id(("appr-fork-btn", turn_id))
                                .cursor_pointer()
                                .h(px(28.0))
                                .px(px(12.5))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.accent_border)
                                .hover(|s| s.bg(pal.accent_soft))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer_pending_tool_approval(
                                        turn_idx,
                                        ToolApprovalDecision::SaveAsNewTable(fork_name.clone()),
                                        cx,
                                    );
                                }))
                                .child("另存为新表"),
                        )
                        .child(
                            div()
                                .id(("appr-diff-jump-btn", turn_id))
                                .cursor_pointer()
                                .h(px(28.0))
                                .px(px(11.5))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.glass_border)
                                .hover(|s| s.bg(pal.surface_hover))
                                .flex()
                                .items_center()
                                .text_size(px(10.5))
                                .text_color(pal.ink_secondary)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.capture_agent_scroll_anchor();
                                    this.apply_action(
                                        WorkbenchAction::SwitchStage(SpatialStage::Sheet),
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }))
                                .child("查看差异表"),
                        )
                    })
                    .child(
                        div()
                            .id(("appr-reject-btn", turn_id))
                            .cursor_pointer()
                            .h(px(28.0))
                            .px(px(11.5))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| {
                                s.border_color(pal.cinnabar_danger)
                                    .text_color(pal.cinnabar_danger)
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_pending_tool_approval(
                                    turn_idx,
                                    ToolApprovalDecision::Reject(None),
                                    cx,
                                );
                            }))
                            .child("拒绝"),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_legacy_l2_card(
        &self,
        turn_id: usize,
        tbl_nm: String,
        desc: String,
        affected: u64,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let new_tbl_name = format!("{}_修改版", tbl_nm);
        div()
            .ml(px(26.0))
            .p(px(space::L + 2.0))
            .rounded(px(radius::CARD + 2.0))
            .bg(pal.amber_soft)
            .border_1()
            .border_color(pal.amber_warn)
            .flex()
            .flex_col()
            .gap(px(space::M + 1.0))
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
                            .gap(px(space::S))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(vec_icon(IconName::TriangleAlert, 13.5, pal.amber_warn))
                            .child(format!("L2 变更审阅 · {}（预计影响 {} 行）", tbl_nm, affected)),
                    )
                    .child(div().text_size(px(10.5)).text_color(pal.ink_muted).child(desc)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(space::M))
                    .child(
                        div()
                            .id(("l2-commit-btn", turn_id))
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(12.5))
                            .rounded_full()
                            .bg(pal.jade_ok)
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.jade_fg)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(WorkbenchAction::CommitPendingMutation, "用户", win, cx);
                                this.show_ephemeral_toast("变更已确认生效（随时可撤回）", cx);
                            }))
                            .child(vec_icon(IconName::Check, 11.5, pal.jade_fg))
                            .child("确认生效"),
                    )
                    .child(
                        div()
                            .id(("l2-fork-btn", turn_id))
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(12.5))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.accent_border)
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(pal.accent)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::MaterializePendingMutationAsTable {
                                        new_name: new_tbl_name.clone(),
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                                this.show_ephemeral_toast("已另存为新表，原表丝毫无损", cx);
                            }))
                            .child("另存为新表"),
                    )
                    .child(
                        div()
                            .id(("l2-cancel-btn", turn_id))
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(11.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(WorkbenchAction::CancelPendingMutation, "用户", win, cx);
                                this.show_ephemeral_toast("已放弃本次预演变更", cx);
                            }))
                            .child("放弃"),
                    ),
            )
            .into_any_element()
    }
}
