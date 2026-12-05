//! 设置中心 · 智能助手与模型接口控制面（能力工坊 / 大模型与钥匙串 / 涉密专词 / 密码库 / 业务记忆 / 复用口令）

use aurry_proto::{
    AssistantStyle, LlmProviderPreset, ReasoningEffort, ToolApprovalMode, WorkbenchAction,
    format_token_count_short,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    // ═══════════════════════════════════════════════════════════════════════════
    // 模块三：智能助手（悬浮毛玻璃推理舱 · 能力工坊 · 业务口径记忆 · 个人 /口令）
    // ═══════════════════════════════════════════════════════════════════════════
    pub(crate) fn render_assistant_module(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // ── 玻璃舱 1：大模型接口与系统钥匙串 ──────────────────────────────────
            .child(
                Self::glass_pane(Some(pal.pulse), pal).child(
                    div()
                        .p(px(24.0))
                        .child(self.render_llm_engine_block(pal, ts, cx)),
                ),
            )
            // ── 玻璃舱 2：推理深度与能力工坊 ─────────────────────────────────────
            .child(
                Self::glass_pane(None, pal).child(
                    div()
                        .p(px(24.0))
                        .child(self.render_assistant_pro_studio_block(pal, ts, cx)),
                ),
            )
            // ── 双栏玻璃舱 3：业务口径记忆 + 个人 /口令 结晶 ──────────────────────
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_stretch()
                    .gap(px(16.0))
                    .child(
                        div().flex_1().min_w_0().child(
                            Self::glass_pane(None, pal).child(
                                div()
                                    .p(px(22.0))
                                    .child(self.render_workspace_memory_block(pal, ts, cx)),
                            ),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Self::glass_pane(None, pal).child(
                                div()
                                    .p(px(22.0))
                                    .child(self.render_procedural_skills_block(pal, ts, cx)),
                            ),
                        ),
                    ),
            )
    }

    /// 智能助手专业能力工坊
    fn render_assistant_pro_studio_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cfg = self.snapshot.settings.llm_config.clone();
        let temp_desc = if cfg.temperature <= 0.25 {
            "严谨审计"
        } else if cfg.temperature <= 0.65 {
            "均衡稳健"
        } else {
            "发散探索"
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(Self::pane_header(
                "推理深度与能力工坊",
                "精细调控思考预算、采样温度、工具护栏权限与分析简报风格",
                pal.pulse,
                pal,
                ts,
            ))
            // 1. 深度思考强度
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("深度思考强度"),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("自动适配 OpenAI reasoning_effort · Claude thinking · Gemini thinkingBudget · 通义千问"),
                            ),
                    )
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .children(ReasoningEffort::ALL.into_iter().enumerate().map(|(i, ef)| {
                                let on = cfg.reasoning_effort == ef;
                                div()
                                    .id(("pro-effort-opt", i))
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(5.0))
                                    .rounded_full()
                                    .bg(if on {
                                        pal.pulse_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if on {
                                        pal.pulse_border
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .text_size(ts.micro)
                                    .font_weight(if on {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if on { pal.pulse } else { pal.ink_muted })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let mut next = this.snapshot.settings.llm_config.clone();
                                        next.reasoning_effort = ef;
                                        this.apply_action(
                                            WorkbenchAction::UpdateLlmConfig {
                                                config: next,
                                                api_key: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(ef.label_cn())
                            })),
                    ),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 2. 采样温度滑动条
            .child(
                div()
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
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.5))
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child("采样温度 (Temperature)"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child("低温确保 SQL 严谨稳定，高温激发多维发散洞察"),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.pulse)
                                    .child(format!("{:.2} · {}", cfg.temperature, temp_desc)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child("0.00"),
                            )
                            .child(div().flex_1().child(Slider::new(&self.control.llm_temp_slider)))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child("1.20"),
                            ),
                    ),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 3. 三联能力配额
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .child("最大输出长度"),
                            )
                            .child(
                                div()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .flex()
                                    .gap(px(2.0))
                                    .children(
                                        [(0u32, "不限"), (8192, "8K"), (32768, "32K"), (65536, "64K")]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, (tok, lbl))| {
                                                let on = cfg.max_output_tokens == tok;
                                                div()
                                                    .id(("pro-maxtok", i))
                                                    .cursor_pointer()
                                                    .flex_1()
                                                    .py(px(4.5))
                                                    .rounded_full()
                                                    .bg(if on {
                                                        pal.accent_soft
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .font_family(mono_font_family())
                                                    .text_size(px(10.5))
                                                    .font_weight(if on {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if on {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_muted
                                                    })
                                                    .on_click(cx.listener(move |this, _, win, cx| {
                                                        let mut next =
                                                            this.snapshot.settings.llm_config.clone();
                                                        next.max_output_tokens = tok;
                                                        this.apply_action(
                                                            WorkbenchAction::UpdateLlmConfig {
                                                                config: next,
                                                                api_key: None,
                                                            },
                                                            "用户",
                                                            win,
                                                            cx,
                                                        );
                                                    }))
                                                    .child(lbl)
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .child("单轮最大工具步数"),
                            )
                            .child(
                                div()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .flex()
                                    .gap(px(2.0))
                                    .children(
                                        [(0usize, "不限"), (16, "16步"), (32, "32步"), (64, "64步")]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, (st, lbl))| {
                                                let on = cfg.max_steps == st;
                                                div()
                                                    .id(("pro-maxsteps", i))
                                                    .cursor_pointer()
                                                    .flex_1()
                                                    .py(px(4.5))
                                                    .rounded_full()
                                                    .bg(if on {
                                                        pal.accent_soft
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(10.5))
                                                    .font_weight(if on {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if on {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_muted
                                                    })
                                                    .on_click(cx.listener(move |this, _, win, cx| {
                                                        let mut next =
                                                            this.snapshot.settings.llm_config.clone();
                                                        next.max_steps = st;
                                                        this.apply_action(
                                                            WorkbenchAction::UpdateLlmConfig {
                                                                config: next,
                                                                api_key: None,
                                                            },
                                                            "用户",
                                                            win,
                                                            cx,
                                                        );
                                                    }))
                                                    .child(lbl)
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .child("默认上下文表上限"),
                            )
                            .child(
                                div()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .flex()
                                    .gap(px(2.0))
                                    .children(
                                        [(8usize, "8表"), (16, "16表"), (32, "32表"), (256, "全部")]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, (lim, lbl))| {
                                                let on = cfg.context_table_limit == lim;
                                                div()
                                                    .id(("pro-tbllim", i))
                                                    .cursor_pointer()
                                                    .flex_1()
                                                    .py(px(4.5))
                                                    .rounded_full()
                                                    .bg(if on {
                                                        pal.accent_soft
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(10.5))
                                                    .font_weight(if on {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if on {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_muted
                                                    })
                                                    .on_click(cx.listener(move |this, _, win, cx| {
                                                        let mut next =
                                                            this.snapshot.settings.llm_config.clone();
                                                        next.context_table_limit = lim;
                                                        this.apply_action(
                                                            WorkbenchAction::UpdateLlmConfig {
                                                                config: next,
                                                                api_key: None,
                                                            },
                                                            "用户",
                                                            win,
                                                            cx,
                                                        );
                                                    }))
                                                    .child(lbl)
                                            }),
                                    ),
                            ),
                    ),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 3b. 上下文窗口自适应档位（默认跟随探测/内置档案自动适配，也可手动覆盖）
            .child({
                let eff_win = format_token_count_short(cfg.effective_context_window());
                let eff_hist = format_token_count_short(cfg.effective_history_token_budget());
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("上下文窗口上限"),
                            )
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(format!(
                                        "当前生效窗口 {} · 自动历史压缩阈值约 {}",
                                        eff_win, eff_hist
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(
                                [
                                    (0u32, "自动"),
                                    (32_768, "32K"),
                                    (128_000, "128K"),
                                    (200_000, "200K"),
                                    (1_048_576, "1M"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (win_tok, lbl))| {
                                    let on = cfg.context_window_tokens == win_tok;
                                    div()
                                        .id(("pro-ctxwin", i))
                                        .cursor_pointer()
                                        .px(px(11.0))
                                        .py(px(4.5))
                                        .rounded_full()
                                        .bg(if on {
                                            pal.accent_soft
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .font_family(mono_font_family())
                                        .text_size(px(10.5))
                                        .font_weight(if on {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if on {
                                            pal.accent
                                        } else {
                                            pal.ink_muted
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            let mut next =
                                                this.snapshot.settings.llm_config.clone();
                                            next.context_window_tokens = win_tok;
                                            this.apply_action(
                                                WorkbenchAction::UpdateLlmConfig {
                                                    config: next,
                                                    api_key: None,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(lbl)
                                }),
                            ),
                    )
            })
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 4. 工具执行审批 + 表达风格
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(20.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("工具执行审批策略"),
                            )
                            .child(
                                div()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .flex()
                                    .gap(px(3.0))
                                    .children(ToolApprovalMode::ALL.into_iter().enumerate().map(
                                        |(i, mode)| {
                                            let on = cfg.tool_approval_mode == mode;
                                            div()
                                                .id(("pro-toolmode", i))
                                                .cursor_pointer()
                                                .flex_1()
                                                .py(px(5.0))
                                                .rounded_full()
                                                .bg(if on {
                                                    pal.jade_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(ts.micro)
                                                .font_weight(if on {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if on {
                                                    pal.jade_ok
                                                } else {
                                                    pal.ink_muted
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    let mut next =
                                                        this.snapshot.settings.llm_config.clone();
                                                    next.tool_approval_mode = mode;
                                                    this.apply_action(
                                                        WorkbenchAction::UpdateLlmConfig {
                                                            config: next,
                                                            api_key: None,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(mode.label_cn())
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(cfg.tool_approval_mode.desc_cn()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("回复表达风格"),
                            )
                            .child(
                                div()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .flex()
                                    .gap(px(3.0))
                                    .children(AssistantStyle::ALL.into_iter().enumerate().map(
                                        |(i, st)| {
                                            let on = cfg.assistant_style == st;
                                            div()
                                                .id(("pro-style", i))
                                                .cursor_pointer()
                                                .flex_1()
                                                .py(px(5.0))
                                                .rounded_full()
                                                .bg(if on {
                                                    pal.pulse_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(ts.micro)
                                                .font_weight(if on {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if on {
                                                    pal.pulse
                                                } else {
                                                    pal.ink_muted
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    let mut next =
                                                        this.snapshot.settings.llm_config.clone();
                                                    next.assistant_style = st;
                                                    this.apply_action(
                                                        WorkbenchAction::UpdateLlmConfig {
                                                            config: next,
                                                            api_key: None,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(st.label_cn())
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child("即时调整 Markdown 简报结构、量化密度与结论呈现方式"),
                            ),
                    ),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 5. 专属系统附加指令
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("专属系统附加指令（选填）"),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("附加至每轮对话系统提示词末尾，例如「所有金额保留两位小数并换算为万元」"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(
                                Self::glass_field(pal)
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.control.llm_custom_prompt_input).appearance(false)),
                            )
                            .child(
                                div()
                                    .id("pro-save-sysprompt")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(14.0))
                                    .rounded(px(9.5))
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.pulse)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let prompt = this
                                            .control.llm_custom_prompt_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_string();
                                        let mut next = this.snapshot.settings.llm_config.clone();
                                        next.custom_system_prompt = prompt;
                                        this.apply_action(
                                            WorkbenchAction::UpdateLlmConfig {
                                                config: next,
                                                api_key: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.show_ephemeral_toast("已保存专属系统附加指令", cx);
                                    }))
                                    .child("保存指令"),
                            ),
                    ),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 6. 悬浮窗自动大模型建议开关
            .child(
                div()
                    .id("pro-toggle-ai-suggest")
                    .cursor_pointer()
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let mut next = this.snapshot.settings.llm_config.clone();
                        next.auto_ai_suggestions = !next.auto_ai_suggestions;
                        this.apply_action(
                            WorkbenchAction::UpdateLlmConfig {
                                config: next,
                                api_key: None,
                            },
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("悬浮窗自动大模型建议"),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("切换数据表或聚焦列时自动向已配置大模型请求定制分析胶囊（关闭后仍可手动刷新）"),
                            ),
                    )
                    .child(Self::render_micro_switch(
                        cfg.auto_ai_suggestions,
                        pal.pulse,
                        pal,
                    )),
            )
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 7. 助手查询结果自动投影表格开关（默认关闭，不打断用户当前看表）
            .child(
                div()
                    .id("pro-toggle-auto-sheet")
                    .cursor_pointer()
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let mut next = this.snapshot.settings.llm_config.clone();
                        next.auto_show_sql_in_sheet = !next.auto_show_sql_in_sheet;
                        this.apply_action(
                            WorkbenchAction::UpdateLlmConfig {
                                config: next,
                                api_key: None,
                            },
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .child(div().text_size(ts.body).font_weight(FontWeight::MEDIUM).text_color(pal.ink_primary).child("助手查询自动投影到表格浏览页"))
                            .child(div().text_size(ts.micro).text_color(pal.ink_muted).child("默认关闭：助手执行 SQL 仅在产物栏展示并支持一键载入表格，不再覆盖你正在浏览的数据表")),
                    )
                    .child(Self::render_micro_switch(cfg.auto_show_sql_in_sheet, pal.pulse, pal)),
            )
    }

    // ── 各模块内部透明毛玻璃子块 ───────────────────────────────────────────────

    fn render_llm_engine_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cfg = &self.snapshot.settings.llm_config;
        let cur_preset = cfg.provider;
        let active_custom = cfg.active_custom_endpoint().cloned();
        let custom_endpoints = cfg.custom_endpoints.clone();
        let active_display = cfg.active_display_name();
        let active_requires_key = cfg.active_requires_api_key();
        let key_masked = self.snapshot.llm_api_key_masked.clone();
        let pkey_clear = cfg.active_keychain_key();
        let testing = self.control.llm_testing;
        let test_status = self.control.llm_test_status.clone();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(Self::pane_header(
                        "大模型推理引擎",
                        "内置 11 款主流与本机/政务内网引擎，支持不限个数自定义名称接口与独立密钥隔离",
                        pal.pulse,
                        pal,
                        ts,
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded_full()
                            .bg(pal.pulse_soft)
                            .border_1()
                            .border_color(pal.pulse_border)
                            .font_family(mono_font_family())
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.pulse)
                            .child(format!("{} · {}", active_display, cfg.model)),
                    ),
            )
            // 内置供应商 + 全部用户自定义接口（不限个数）+ 一键新增按钮
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.5))
                    .children(LlmProviderPreset::ALL.into_iter().enumerate().map(|(i, p)| {
                        let active = active_custom.is_none() && cur_preset == p;
                        let is_local = p.is_local_or_intranet();
                        div()
                            .id(("llm-preset", i))
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .border_1()
                            .when(active, |d| {
                                d.bg(pal.pulse_soft)
                                    .border_color(pal.pulse)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.pulse)
                            })
                            .when(!active, |d| {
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
                            .gap(px(5.5))
                            .text_size(ts.micro)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.select_llm_preset(p, win, cx);
                            }))
                            .when(is_local, |d| {
                                d.child(div().size(px(5.0)).rounded_full().bg(pal.jade_ok))
                            })
                            .child(p.label_cn())
                    }))
                    .children(custom_endpoints.into_iter().enumerate().map(|(ci, ep)| {
                        let ep_id = ep.id.clone();
                        let ep_name = if ep.name.trim().is_empty() {
                            format!("自定义接口 {}", ci + 1)
                        } else {
                            ep.name.clone()
                        };
                        let is_active = active_custom
                            .as_ref()
                            .is_some_and(|a| a.id == ep.id);
                        div()
                            .id(("llm-custom-ep", ci))
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .border_1()
                            .when(is_active, |d| {
                                d.bg(pal.accent_soft)
                                    .border_color(pal.accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                            })
                            .when(!is_active, |d| {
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
                            .gap(px(5.0))
                            .text_size(ts.micro)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.select_custom_llm_endpoint(ep_id.clone(), win, cx);
                            }))
                            .child(vec_icon(
                                IconName::Link2,
                                10.5,
                                if is_active {
                                    pal.accent
                                } else {
                                    pal.ink_faint
                                },
                            ))
                            .child(ep_name)
                    }))
                    .child(
                        div()
                            .id("llm-add-custom-ep-btn")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .border_1()
                            .border_color(pal.accent_border)
                            .bg(pal.accent_soft)
                            .hover(|s| s.border_color(pal.accent))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.add_custom_llm_endpoint(win, cx);
                            }))
                            .child(vec_icon(IconName::Plus, 11.0, pal.accent))
                            .child("新增自定义接口"),
                    ),
            )
            // 自定义接口专属编辑行：自定义名称 + 协议格式切换 + 删除此接口
            .when_some(active_custom.clone(), |col, ep| {
                let ep_id_del = ep.id.clone();
                let cur_wire = ep.wire_format;
                col.child(
                    div()
                        .w_full()
                        .p(px(12.0))
                        .rounded(px(11.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.accent_border)
                        .flex()
                        .items_end()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child("自定义接口名称"),
                                )
                                .child(
                                    Self::glass_field(pal)
                                        .text_size(ts.caption)
                                        .child(
                                            Input::new(&self.control.llm_custom_name_input)
                                                .appearance(false),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child("通信协议"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .children(
                                            [
                                                (aurry_proto::LlmWireFormat::OpenAiCompat, "OpenAI"),
                                                (aurry_proto::LlmWireFormat::Anthropic, "Anthropic"),
                                                (aurry_proto::LlmWireFormat::Gemini, "Gemini"),
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(fi, (fmt, lbl))| {
                                                let sel = cur_wire == fmt;
                                                div()
                                                    .id(("custom-wire-fmt", fi))
                                                    .cursor_pointer()
                                                    .h(px(30.0))
                                                    .px(px(10.0))
                                                    .rounded(px(7.5))
                                                    .border_1()
                                                    .when(sel, |d| {
                                                        d.bg(pal.accent_soft)
                                                            .border_color(pal.accent)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.accent)
                                                    })
                                                    .when(!sel, |d| {
                                                        d.bg(pal.surface)
                                                            .border_color(pal.border)
                                                            .text_color(pal.ink_muted)
                                                            .hover(|s| {
                                                                s.text_color(pal.ink_primary)
                                                            })
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(11.0))
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.set_active_custom_wire_format(
                                                                fmt, win, cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(lbl)
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("llm-del-custom-ep-btn")
                                .cursor_pointer()
                                .h(px(30.0))
                                .px(px(10.0))
                                .rounded(px(7.5))
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger.opacity(0.38))
                                .hover(|s| s.opacity(0.85))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.delete_custom_llm_endpoint(ep_id_del.clone(), win, cx);
                                }))
                                .child(vec_icon(IconName::Trash, 11.5, pal.cinnabar_danger))
                                .child("删除"),
                        ),
                )
            })
            .child(div().h(px(1.0)).w_full().bg(pal.hairline))
            // 接口地址 + 模型名双栏
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_secondary)
                                    .child("接口地址 (Base URL)"),
                            )
                            .child(
                                Self::glass_field(pal)
                                    .font_family(mono_font_family())
                                    .text_size(ts.caption)
                                    .child(Input::new(&self.control.llm_base_url_input).appearance(false)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(268.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child("模型名称 (Model)"),
                                    )
                                    .when(active_custom.is_none(), |row| {
                                        row.child(
                                            div()
                                                .id("llm-reset-preset-default")
                                                .cursor_pointer()
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .hover(|s| s.text_color(pal.pulse))
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.reset_current_llm_preset_defaults(win, cx);
                                                }))
                                                .child("恢复预设默认"),
                                        )
                                    }),
                            )
                            .child(
                                Self::glass_field(pal)
                                    .font_family(mono_font_family())
                                    .text_size(ts.caption)
                                    .child(Input::new(&self.control.llm_model_input).appearance(false)),
                            ),
                    ),
            )
            // API Key + 保存与连通测试
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(match &key_masked {
                                        Some(m) => format!(
                                            "API 密钥 · 已收录：{}（{}）",
                                            m, self.snapshot.keychain_backend
                                        ),
                                        None if !active_requires_key => {
                                            "API 密钥 · 本地/内网私有引擎默认免密钥，有鉴权时选填"
                                                .to_string()
                                        }
                                        None => format!(
                                            "API 密钥 · 将自动托管至 {}",
                                            self.snapshot.keychain_backend
                                        ),
                                    }),
                            )
                            .when(key_masked.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("llm-clear-key-btn")
                                        .cursor_pointer()
                                        .text_size(px(10.5))
                                        .text_color(pal.cinnabar_danger)
                                        .hover(|s| s.opacity(0.8))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::ClearLlmApiKey {
                                                    provider_key: pkey_clear.clone(),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast("已清除该引擎密钥", cx);
                                        }))
                                        .child("清除密钥"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                Self::glass_field(pal)
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.control.llm_api_key_input).appearance(false)),
                            )
                            .child(
                                div()
                                    .id("llm-save-cfg-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(16.0))
                                    .rounded(px(9.5))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.save_llm_config_from_inputs(win, cx);
                                    }))
                                    .child(vec_icon(IconName::Check, 12.5, pal.accent_fg))
                                    .child("保存配置"),
                            )
                            .child(
                                div()
                                    .id("llm-test-conn-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(14.0))
                                    .rounded(px(9.5))
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .hover(|s| s.border_color(pal.pulse_border))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !this.control.llm_testing {
                                            this.run_llm_connectivity_test(win, cx);
                                        }
                                    }))
                                    .child(vec_icon(IconName::Sparkles, 12.5, pal.pulse))
                                    .child(if testing { "探测中…" } else { "探测模型与连通" }),
                            ),
                    )
                    .when_some(test_status, |el, (ok, msg)| {
                        el.child(
                            div()
                                .px(px(13.0))
                                .py(px(9.0))
                                .rounded(px(9.5))
                                .bg(if ok { pal.jade_soft } else { pal.amber_soft })
                                .border_1()
                                .border_color(if ok {
                                    pal.jade_ok.opacity(0.45)
                                } else {
                                    pal.amber_warn.opacity(0.5)
                                })
                                .flex()
                                .items_center()
                                .gap(px(7.5))
                                .text_size(ts.micro)
                                .text_color(if ok { pal.jade_ok } else { pal.ink_primary })
                                .child(vec_icon(
                                    if ok {
                                        IconName::CircleCheck
                                    } else {
                                        IconName::TriangleAlert
                                    },
                                    13.5,
                                    if ok { pal.jade_ok } else { pal.amber_warn },
                                ))
                                .child(msg),
                        )
                    })
                    .when_some(self.control.llm_probe_report.clone(), |el, rep| {
                        let cur_model = self.snapshot.settings.llm_config.model.clone();
                        let active_ctx = format_token_count_short(
                            rep.active_model.context_window.unwrap_or(128_000) as usize,
                        );
                        let active_out = format_token_count_short(
                            rep.active_model.max_output_tokens.unwrap_or(8_192) as usize,
                        );
                        let models = rep.available_models.clone();
                        el.child(
                            div()
                                .w_full()
                                .p(px(13.0))
                                .rounded(px(11.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.hairline)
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
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(6.0))
                                                .font_family(mono_font_family())
                                                .font_features(tabular_nums())
                                                .text_size(px(10.5))
                                                .child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(2.5))
                                                        .rounded_full()
                                                        .bg(pal.accent_soft)
                                                        .text_color(pal.accent)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(format!(
                                                            "上下文 {} · {}",
                                                            active_ctx, rep.active_model.source
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(2.5))
                                                        .rounded_full()
                                                        .bg(pal.glass_pill)
                                                        .text_color(pal.ink_secondary)
                                                        .child(format!("输出 {}", active_out)),
                                                )
                                                .when(rep.active_model.supports_reasoning, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(8.0))
                                                            .py(px(2.5))
                                                            .rounded_full()
                                                            .bg(pal.pulse_soft)
                                                            .text_color(pal.pulse)
                                                            .child("支持深度思考"),
                                                    )
                                                })
                                                .when(rep.active_model.supports_tools, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(8.0))
                                                            .py(px(2.5))
                                                            .rounded_full()
                                                            .bg(pal.jade_soft)
                                                            .text_color(pal.jade_ok)
                                                            .child("支持工具调度"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .font_features(tabular_nums())
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!("{} ms", rep.latency_ms)),
                                        ),
                                )
                                .when(!models.is_empty(), |box_el| {
                                    box_el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "接口发现 {} 个模型（点选即切换）",
                                                        models.len()
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id("probed-models-scroll")
                                                    .max_h(px(140.0))
                                                    .overflow_y_scrollbar()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap(px(6.0))
                                                    .children(
                                                        models.into_iter().take(60).enumerate().map(
                                                            |(mi, info)| {
                                                                let is_sel = info
                                                                    .id
                                                                    .eq_ignore_ascii_case(
                                                                        &cur_model,
                                                                    );
                                                                let ctx_tag = info
                                                                    .context_window
                                                                    .map(|c| {
                                                                        format_token_count_short(
                                                                            c as usize,
                                                                        )
                                                                    });
                                                                let info_click = info.clone();
                                                                div()
                                                                    .id(("probed-model-chip", mi))
                                                                    .cursor_pointer()
                                                                    .px(px(9.5))
                                                                    .py(px(4.0))
                                                                    .rounded(px(7.0))
                                                                    .border_1()
                                                                    .when(is_sel, |d| {
                                                                        d.bg(pal.pulse_soft)
                                                                            .border_color(pal.pulse)
                                                                            .text_color(pal.pulse)
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                    })
                                                                    .when(!is_sel, |d| {
                                                                        d.bg(pal.surface)
                                                                            .border_color(pal.border)
                                                                            .text_color(
                                                                                pal.ink_secondary,
                                                                            )
                                                                            .hover(|s| {
                                                                                s.border_color(
                                                                                    pal.accent_border,
                                                                                )
                                                                                .text_color(
                                                                                    pal.ink_primary,
                                                                                )
                                                                            })
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(5.0))
                                                                    .font_family(mono_font_family())
                                                                    .text_size(px(10.5))
                                                                    .on_click(cx.listener(
                                                                        move |this, _, win, cx| {
                                                                            this.select_probed_llm_model(
                                                                                info_click.clone(),
                                                                                win,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(info.id)
                                                                    .when_some(ctx_tag, |d, ct| {
                                                                        d.child(
                                                                            div()
                                                                                .text_size(px(9.0))
                                                                                .text_color(
                                                                                    pal.ink_faint,
                                                                                )
                                                                                .child(ct),
                                                                        )
                                                                    })
                                                            },
                                                        ),
                                                    ),
                                            ),
                                    )
                                }),
                        )
                    }),
            )
    }

    pub(crate) fn render_custom_secret_terms_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let terms = self.snapshot.settings.custom_secret_terms.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("自定义涉密词典"),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child("出境经 Aho-Corasick 自动替换为 ⟨密词_NN⟩ 并本机还原"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.control.secret_term_input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("pref-add-secret-term")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(13.0))
                            .rounded(px(9.5))
                            .bg(pal.amber_soft)
                            .border_1()
                            .border_color(pal.amber_warn.opacity(0.55))
                            .hover(|s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.amber_warn)
                            .on_click(cx.listener(|this, _, win, cx| {
                                let term = this.control.secret_term_input.read(cx).value().trim().to_string();
                                if !term.is_empty() {
                                    this.apply_action(
                                        WorkbenchAction::AddCustomSecretTerm { term },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.control.secret_term_input
                                        .update(cx, |s, cx| s.set_value("", win, cx));
                                }
                            }))
                            .child(vec_icon(IconName::Plus, 11.5, pal.amber_warn))
                            .child("添加"),
                    ),
            )
            .child(if terms.is_empty() {
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_faint)
                    .child("尚未录入自定义密词（系统已内置识别身份证、手机、银行卡、信用代码与人名）。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.0))
                    .children(terms.into_iter().enumerate().map(|(i, term)| {
                        let rm_term = term.clone();
                        div()
                            .id(("sec-term-chip", i))
                            .px(px(10.0))
                            .py(px(4.5))
                            .rounded_full()
                            .bg(pal.amber_soft)
                            .border_1()
                            .border_color(pal.amber_warn.opacity(0.45))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(ts.micro)
                            .text_color(pal.ink_primary)
                            .child(vec_icon(IconName::Shield, 10.5, pal.amber_warn))
                            .child(term)
                            .child(
                                div()
                                    .id(("sec-term-rm", i))
                                    .cursor_pointer()
                                    .p(px(1.5))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::RemoveCustomSecretTerm {
                                                term: rm_term.clone(),
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 10.0, pal.ink_muted)),
                            )
                    }))
                    .into_any_element()
            })
    }

    pub(crate) fn render_vault_password_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = self.snapshot.vault_passwords.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(Self::pane_header(
                "本机常用解密密码本",
                "导入加密 Excel 时纯内存自动试密，界面永不回显明文",
                pal.amber_warn,
                pal,
                ts,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.control.vault_label_input).appearance(false)),
                    )
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.control.vault_password_input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("vault-add-pwd-btn")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(14.0))
                            .rounded(px(9.5))
                            .bg(pal.accent)
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .on_click(cx.listener(|this, _, win, cx| {
                                let label = this.control.vault_label_input.read(cx).value().to_string();
                                let pwd = this.control.vault_password_input.read(cx).value().to_string();
                                if pwd.trim().is_empty() {
                                    this.show_ephemeral_toast("请输入要保存的解密密码", cx);
                                    return;
                                }
                                this.apply_action(
                                    WorkbenchAction::AddVaultPassword {
                                        label,
                                        password: pwd,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                                this.control.vault_label_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                this.control.vault_password_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                this.show_ephemeral_toast("已安全收录至本机常用密码本", cx);
                            }))
                            .child(vec_icon(IconName::KeyRound, 12.0, pal.accent_fg))
                            .child("存入密码本"),
                    ),
            )
            .child(if items.is_empty() {
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_faint)
                    .child("尚未收录常用密码。导入加密表格解锁时勾选「记住密码」也会自动同步于此。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.5))
                    .children(items.into_iter().map(|it| {
                        let rm_id = it.id;
                        div()
                            .id(("vault-item", it.id as usize))
                            .px(px(11.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(7.5))
                            .child(vec_icon(IconName::KeyRound, 11.0, pal.amber_warn))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(it.label),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_muted)
                                    .child(it.masked_preview),
                            )
                            .child(
                                div()
                                    .id(("vault-rm", it.id as usize))
                                    .cursor_pointer()
                                    .p(px(1.5))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::RemoveVaultPassword { id: rm_id },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 10.5, pal.ink_muted)),
                            )
                    }))
                    .into_any_element()
            })
    }

    fn render_workspace_memory_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let memories = self.snapshot.workspace_memories.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(Self::pane_header(
                "业务口径记忆",
                "对话与智能建议自动注入，告别反复解释指标定义",
                pal.accent,
                pal,
                ts,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                Self::glass_field(pal)
                                    .w(px(140.0))
                                    .flex_shrink_0()
                                    .child(Input::new(&self.control.memory_title_input).appearance(false)),
                            )
                            .child(
                                Self::glass_field(pal)
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.control.memory_content_input).appearance(false)),
                            )
                            .child(
                                div()
                                    .id("pref-add-memory-btn")
                                    .cursor_pointer()
                                    .h(px(34.0))
                                    .px(px(12.0))
                                    .rounded(px(9.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let title =
                                            this.control.memory_title_input.read(cx).value().to_string();
                                        let content =
                                            this.control.memory_content_input.read(cx).value().to_string();
                                        if content.trim().is_empty() {
                                            this.show_ephemeral_toast("请填写业务口径内容", cx);
                                            return;
                                        }
                                        this.apply_action(
                                            WorkbenchAction::AddWorkspaceMemory {
                                                scope: "current".into(),
                                                title,
                                                content,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.control.memory_title_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        this.control.memory_content_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                    }))
                                    .child("记住"),
                            ),
                    ),
            )
            .child(if memories.is_empty() {
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_faint)
                    .child("尚未录入业务口径，例如：「有效补贴 = 已发放且金额大于 0」。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(memories.into_iter().enumerate().map(|(idx, m)| {
                        let mid = m.id;
                        let is_global = m.scope == "global";
                        div()
                            .id(("mem-card", mid as usize))
                            .py(px(9.0))
                            .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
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
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded_full()
                                            .bg(pal.accent_soft)
                                            .text_size(px(9.5))
                                            .text_color(pal.accent)
                                            .child(if is_global { "全局" } else { "本库" }),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(m.title),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_muted)
                                            .child(m.content),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("mem-rm", mid as usize))
                                    .cursor_pointer()
                                    .p(px(3.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::RemoveWorkspaceMemory { id: mid },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                            )
                    }))
                    .into_any_element()
            })
    }

    fn render_procedural_skills_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let skills = self.snapshot.procedural_skills.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(Self::pane_header(
                "个人 /口令 工作流",
                "在底部悬浮舱敲 / 即可一键唤起并重放常用分析流程",
                pal.pulse,
                pal,
                ts,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Self::glass_field(pal)
                            .w(px(126.0))
                            .flex_shrink_0()
                            .font_family(mono_font_family())
                            .child(Input::new(&self.control.skill_trigger_input).appearance(false)),
                    )
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.control.skill_prompt_input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("pref-add-skill-btn")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded(px(9.5))
                            .bg(pal.pulse_soft)
                            .border_1()
                            .border_color(pal.pulse_border)
                            .hover(|s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .text_size(ts.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.pulse)
                            .on_click(cx.listener(|this, _, win, cx| {
                                let trig = this.control.skill_trigger_input.read(cx).value().to_string();
                                let tmpl = this.control.skill_prompt_input.read(cx).value().to_string();
                                if trig.trim().is_empty() || tmpl.trim().is_empty() {
                                    this.show_ephemeral_toast("请填写口令名与指令模板", cx);
                                    return;
                                }
                                this.apply_action(
                                    WorkbenchAction::SaveProceduralSkill {
                                        trigger: trig,
                                        description: "个人工作流口令".into(),
                                        prompt_template: tmpl,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                                this.control.skill_trigger_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                this.control.skill_prompt_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                            }))
                            .child("保存"),
                    ),
            )
            .child(if skills.is_empty() {
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_faint)
                    .child("尚未创建个人口令，例如：/月报核查 →「检查空值、异常大额并汇总」。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.5))
                    .children(skills.into_iter().map(|sk| {
                        let sid = sk.id;
                        let is_js_recipe = sk.kind == aurry_proto::SkillKind::PythonRecipe;
                        let desc_or_tpl = if is_js_recipe {
                            if sk.description.trim().is_empty() {
                                "本地 QuickJS 0 Token 配方".to_string()
                            } else {
                                sk.description
                            }
                        } else {
                            sk.prompt_template
                        };
                        div()
                            .id(("skill-pill", sid as usize))
                            .px(px(10.5))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(if is_js_recipe {
                                pal.jade_soft
                            } else {
                                pal.pulse_soft
                            })
                            .border_1()
                            .border_color(if is_js_recipe {
                                pal.jade_ok.opacity(0.45)
                            } else {
                                pal.pulse_border
                            })
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_js_recipe {
                                        pal.jade_ok
                                    } else {
                                        pal.pulse
                                    })
                                    .child(sk.trigger),
                            )
                            .when(is_js_recipe, |d| {
                                d.child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(pal.surface)
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.jade_ok)
                                        .child("JS 配方"),
                                )
                            })
                            .child(
                                div()
                                    .max_w(px(210.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_secondary)
                                    .child(desc_or_tpl),
                            )
                            .child(
                                div()
                                    .id(("skill-rm", sid as usize))
                                    .cursor_pointer()
                                    .p(px(1.5))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::RemoveProceduralSkill { id: sid },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 10.0, pal.ink_muted)),
                            )
                    }))
                    .into_any_element()
            })
    }
}
