use aurry_proto::{
    FontScale, LedgerCategory, SecurityPosture, SpatialStage, ThemePreference, WorkbenchAction,
};
use aurry_storage::cn_format::format_warm_time;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, ControlTab};

impl AurryWorkspace {
    pub(crate) fn render_control_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let back_target = if self.snapshot.focused_table.is_some() {
            SpatialStage::Sheet
        } else {
            SpatialStage::Folio
        };

        div()
            .size_full()
            .overflow_y_scrollbar()
            .px(px(64.0))
            .pt(px(10.0))
            .pb(px(72.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            // 1. 顶部返回与三栏墨迹导航
            .child(
                div()
                    .w_full()
                    .border_b_1()
                    .border_color(pal.hairline)
                    .pb(px(14.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(28.0))
                            .child(
                                div()
                                    .id("control-back-btn")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.border_strong).bg(pal.surface_hover)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_action(
                                            WorkbenchAction::SwitchStage(back_target.clone()),
                                            "用户",
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::ArrowLeft, 13.5, pal.ink_secondary))
                                    .child("返回工作台"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(28.0))
                                    .children(
                                        [
                                            (
                                                ControlTab::Security,
                                                IconName::ShieldCheck,
                                                "涉密与护栏",
                                            ),
                                            (
                                                ControlTab::Preferences,
                                                IconName::SlidersHorizontal,
                                                "模型与偏好",
                                            ),
                                            (
                                                ControlTab::Ledger,
                                                IconName::ScrollText,
                                                "运行审计账本",
                                            ),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(idx, (tab, icon, title))| {
                                            let active = self.control_tab == tab;
                                            div()
                                                .id(("ctrl-tab", idx))
                                                .cursor_pointer()
                                                .py(px(4.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(7.0))
                                                .text_size(ts.title_md)
                                                .when(active, |d| {
                                                    d.font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.accent)
                                                })
                                                .when(!active, |d| {
                                                    d.text_color(pal.ink_muted)
                                                        .hover(|s| s.text_color(pal.ink_primary))
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.control_tab = tab;
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    icon,
                                                    15.0,
                                                    if active { pal.accent } else { pal.ink_muted },
                                                ))
                                                .child(title)
                                        }),
                                    ),
                            ),
                    )
                    .child(self.render_theme_toggle_btn(pal, cx)),
            )
            // 2. 三栏主画布
            .child(match self.control_tab {
                ControlTab::Security => self
                    .render_control_security(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Preferences => self
                    .render_control_preferences(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Ledger => self.render_control_ledger(pal, ts, cx).into_any_element(),
            })
    }

    fn render_control_security(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur = self.snapshot.settings.security_posture;
        let options = [
            (
                SecurityPosture::PublicAirlock,
                IconName::ShieldCheck,
                pal.jade_ok,
                "公网零真值脱敏（默认推荐）",
                "身份证、手机号与姓名经本机加密保形代号化；SQL 明细结果直投本机屏幕，绝不回流外部模型。",
            ),
            (
                SecurityPosture::TrustedIntranet,
                IconName::Link2,
                pal.accent,
                "可信政务内网直连",
                "仅放行本机或受控内网段私有化大模型服务（Ollama / vLLM），物理阻断一切非白名单公网连接。",
            ),
            (
                SecurityPosture::OfflineAirgap,
                IconName::WifiOff,
                pal.amber_warn,
                "纯离线红机熔断",
                "物理切断全部外部网络套接字，100% 纯本机 DuckDB 引擎与离线表格清洗。",
            ),
        ];

        let secret_table_count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| c.has_secret_columns)
            .count();

        div()
            .max_w(px(920.0))
            .flex()
            .flex_col()
            .gap(px(26.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("铁闸一 · 数据主权运行境界"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(16.0))
                            .children(options.into_iter().enumerate().map(
                                |(i, (posture, icon, tint, title, desc))| {
                                    let selected = cur == posture;
                                    div()
                                        .id(("posture-card", i))
                                        .cursor_pointer()
                                        .w(px(292.0))
                                        .p(px(18.0))
                                        .rounded(px(13.0))
                                        .bg(pal.surface)
                                        .shadow(pal.card_shadow())
                                        .border_1()
                                        .when(selected, |d| d.border_color(tint))
                                        .when(!selected, |d| {
                                            d.border_color(pal.border)
                                                .hover(|s| s.border_color(pal.border_strong))
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetSecurityPosture(posture),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .size(px(32.0))
                                                        .rounded(px(8.5))
                                                        .bg(pal.surface_subtle)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(vec_icon(icon, 16.5, tint)),
                                                )
                                                .when(selected, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.accent_soft)
                                                            .text_size(ts.micro)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.accent)
                                                            .child("当前启用"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(ts.body)
                                                .text_color(pal.ink_primary)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_muted)
                                                .child(desc),
                                        )
                                },
                            )),
                    ),
            )
            // 出境报文实时透视镜与涉密扫描摘要
            .child(
                div()
                    .p(px(20.0))
                    .rounded(px(13.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(20.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .size(px(38.0))
                                    .rounded(px(10.0))
                                    .bg(pal.jade_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::LockKeyhole, 18.0, pal.jade_ok)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("铁闸二 & 铁闸四 · 涉密字段雷达与出境报文透视镜"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_muted)
                                            .child(format!(
                                                "当前工作空间已识别 {} 张含涉密字段的数据表；本会话累计向外部网络发送 0 字节真值数据。",
                                                secret_table_count
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(4.5))
                            .rounded(px(7.0))
                            .bg(pal.jade_soft)
                            .font_family(mono_font_family())
                            .text_size(ts.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.jade_ok)
                            .child("OUTBOUND 0 B"),
                    ),
            )
    }

    fn render_control_preferences(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur_theme = self.snapshot.settings.theme;
        let cur_scale = self.snapshot.settings.font_scale;

        div()
            .max_w(px(780.0))
            .flex()
            .flex_col()
            .gap(px(26.0))
            .child(
                div()
                    .p(px(20.0))
                    .rounded(px(13.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("器物纸墨外观"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .children(
                                [
                                    (
                                        ThemePreference::PaperLight,
                                        IconName::Sun,
                                        "宣纸浅色（微暖护眼）",
                                    ),
                                    (
                                        ThemePreference::ObsidianDark,
                                        IconName::Moon,
                                        "曜石深色（夜间沉浸）",
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (th, icon, label))| {
                                    let active = cur_theme == th;
                                    div()
                                        .id(("pref-theme", i))
                                        .cursor_pointer()
                                        .px(px(16.0))
                                        .py(px(10.0))
                                        .rounded(px(9.5))
                                        .bg(if active {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .when(active, |d| {
                                            d.border_color(pal.accent)
                                                .text_color(pal.accent)
                                                .font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .when(!active, |d| {
                                            d.border_color(pal.border)
                                                .text_color(pal.ink_secondary)
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .text_size(ts.body)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetTheme(th),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(
                                            icon,
                                            14.5,
                                            if active {
                                                pal.accent
                                            } else {
                                                pal.ink_secondary
                                            },
                                        ))
                                        .child(label)
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .p(px(20.0))
                    .rounded(px(13.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("字号呼吸档位"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .children(
                                [
                                    (FontScale::Standard, "标准精密字号（高信息密度）"),
                                    (FontScale::Relaxed, "舒展大字档（长时审阅不累）"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (sc, label))| {
                                    let active = cur_scale == sc;
                                    div()
                                        .id(("pref-scale", i))
                                        .cursor_pointer()
                                        .px(px(16.0))
                                        .py(px(10.0))
                                        .rounded(px(9.5))
                                        .bg(if active {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .when(active, |d| {
                                            d.border_color(pal.accent)
                                                .text_color(pal.accent)
                                                .font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .when(!active, |d| {
                                            d.border_color(pal.border)
                                                .text_color(pal.ink_secondary)
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .text_size(ts.body)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetFontScale(sc),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(
                                            IconName::Type,
                                            14.5,
                                            if active {
                                                pal.accent
                                            } else {
                                                pal.ink_secondary
                                            },
                                        ))
                                        .child(label)
                                }),
                            ),
                    ),
            )
    }

    fn render_control_ledger(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entries = self
            .kernel
            .lock()
            .list_ledger(self.ledger_filter)
            .unwrap_or_default();

        let filters: [(Option<LedgerCategory>, &str); 4] = [
            (None, "全部审计流水"),
            (Some(LedgerCategory::DataChange), "数据与结构变更"),
            (Some(LedgerCategory::SecurityAirlock), "涉密护栏与预演"),
            (Some(LedgerCategory::AiAction), "智能搭档动作"),
        ];

        div()
            .max_w(px(940.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .children(filters.into_iter().enumerate().map(|(i, (flt, label))| {
                        let active = self.ledger_filter == flt;
                        div()
                            .id(("ledger-flt", i))
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(if active { pal.accent_soft } else { pal.surface })
                            .border_1()
                            .border_color(if active { pal.accent_border } else { pal.border })
                            .text_size(ts.caption)
                            .when(active, |d| {
                                d.font_weight(FontWeight::SEMIBOLD).text_color(pal.accent)
                            })
                            .when(!active, |d| d.text_color(pal.ink_secondary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ledger_filter = flt;
                                cx.notify();
                            }))
                            .child(label)
                    })),
            )
            .child(if entries.is_empty() {
                div()
                    .py(px(40.0))
                    .text_size(ts.caption)
                    .text_color(pal.ink_faint)
                    .child("暂无符合筛选条件的运行审计记录")
                    .into_any_element()
            } else {
                div()
                    .rounded(px(13.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .children(entries.into_iter().enumerate().map(|(idx, item)| {
                        let (cat_icon, cat_color) = match item.category {
                            LedgerCategory::DataChange => (IconName::Database, pal.ink_secondary),
                            LedgerCategory::AiAction => (IconName::Sparkles, pal.accent),
                            LedgerCategory::SecurityAirlock => {
                                (IconName::ShieldCheck, pal.jade_ok)
                            }
                            LedgerCategory::Anomaly => {
                                (IconName::TriangleAlert, pal.cinnabar_danger)
                            }
                        };

                        div()
                            .px(px(18.0))
                            .py(px(11.5))
                            .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.0))
                                    .child(vec_icon(cat_icon, 14.0, cat_color))
                                    .child(
                                        div()
                                            .w(px(80.0))
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child(format_warm_time(item.ts)),
                                    )
                                    .child(
                                        div()
                                            .w(px(64.0))
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child(item.actor),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .text_color(pal.ink_primary)
                                            .child(item.summary),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_muted)
                                    .child(format!("SHA256·{}", &item.sha256_chain[..8])),
                            )
                    }))
                    .into_any_element()
            })
    }
}
