//! 设置中心 · 涉密护栏治理模块（总览 / 资产雷达 / 脱敏演练 / 审计防篡改链）

use aurry_agent::simulate_airlock_mask;
use aurry_proto::{
    AirlockComplianceTier, AuditReportFormat, SecurityPosture, SensitivityLevel, WorkbenchAction,
};
use aurry_storage::cn_format::{format_audit_timestamp, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::airlock_diff_view::render_airlock_diff_view;
use crate::control_view::SecuritySubTab;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    // ═══════════════════════════════════════════════════════════════════════════
    // 模块二：涉密护栏治理中心 v2（全透明科幻玻璃台 · 唯一入口在设置中心）
    // ═══════════════════════════════════════════════════════════════════════════
    pub(crate) fn render_security_module(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur_posture = self.snapshot.settings.security_posture;
        let secret_table_count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| c.has_secret_columns)
            .count();
        let secret_col_count = self
            .control.asset_radar_items
            .iter()
            .filter(|it| it.sensitivity == SensitivityLevel::Secret)
            .count();
        let term_count = self.snapshot.settings.custom_secret_terms.len();
        let audit_count = self.snapshot.airlock_audit_logs.len();
        let chain_ok = self.snapshot.airlock_chain_intact;
        let keychain_lbl = self.snapshot.keychain_backend.clone();
        let active_sub = self.control.security_subtab;

        let (posture_lbl, posture_tint) = match cur_posture {
            SecurityPosture::PublicAirlock => ("零真值脱敏", pal.jade_ok),
            SecurityPosture::TrustedIntranet => ("内网直连", pal.accent),
            SecurityPosture::OfflineAirgap => ("纯离线熔断", pal.amber_warn),
        };

        let subtabs = [
            (SecuritySubTab::Overview, "全景与边界", IconName::ShieldCheck),
            (SecuritySubTab::AssetRadar, "库表密级雷达", IconName::Database),
            (SecuritySubTab::Simulator, "脱敏实测沙盘", IconName::Sparkles),
            (SecuritySubTab::AuditDiff, "出境审计 Diff", IconName::FileText),
        ];

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // ── 悬浮三联遥测玻璃带（内置顶部 4维发光下划线子标签）──────────────────
            .child(
                Self::glass_pane(Some(posture_tint), pal)
                    // 上半：三联宽幅遥测数字
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_stretch()
                            .child(Self::telemetry_stat_cell(
                                "当前防护姿态",
                                posture_lbl.to_string(),
                                "四道涉密铁闸实时生效",
                                posture_tint,
                                true,
                                pal,
                                ts,
                            ))
                            .child(Self::telemetry_stat_cell(
                                "受控敏感资产",
                                format!(
                                    "{} 密表 · {} 涉密列 · {} 密词",
                                    secret_table_count, secret_col_count, term_count
                                ),
                                "支持全库逐列核验与原位改级",
                                pal.amber_warn,
                                true,
                                pal,
                                ts,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(22.0))
                                    .py(px(16.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.5))
                                            .child(div().size(px(6.0)).rounded_full().bg(
                                                if chain_ok {
                                                    pal.jade_ok
                                                } else {
                                                    pal.cinnabar_danger
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.ink_muted)
                                                    .child("防篡改链与密钥托管"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(if chain_ok {
                                                format!("SHA-256 完整 ({})", audit_count)
                                            } else {
                                                "审计链校验异常".to_string()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_faint)
                                            .child(keychain_lbl),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    // 下半：极简发光下划线四维导航条
                    .child(
                        div()
                            .h(px(46.0))
                            .px(px(22.0))
                            .flex()
                            .items_stretch()
                            .gap(px(28.0))
                            .children(subtabs.into_iter().map(|(tab, label, icon)| {
                                let is_on = tab == active_sub;
                                div()
                                    .id(("sec-subtab", tab as usize))
                                    .cursor_pointer()
                                    .relative()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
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
                                        this.control.security_subtab = tab;
                                        if tab == SecuritySubTab::AssetRadar
                                            || tab == SecuritySubTab::Simulator
                                        {
                                            this.refresh_asset_radar(cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(vec_icon(
                                        icon,
                                        13.5,
                                        if is_on { posture_tint } else { pal.ink_muted },
                                    ))
                                    .child(label)
                                    .when(is_on, |d| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .bottom_0()
                                                .left_0()
                                                .right_0()
                                                .h(px(2.0))
                                                .rounded_full()
                                                .bg(posture_tint),
                                        )
                                    })
                            })),
                    ),
            )
            // ── 当前激活子视图玻璃详情 ─────────────────────────────────────────────
            .child(match active_sub {
                SecuritySubTab::Overview => self
                    .render_security_overview_subtab(cur_posture, pal, ts, cx)
                    .into_any_element(),
                SecuritySubTab::AssetRadar => self
                    .render_security_asset_radar_subtab(pal, ts, cx)
                    .into_any_element(),
                SecuritySubTab::Simulator => self
                    .render_security_simulator_subtab(cur_posture, pal, ts, cx)
                    .into_any_element(),
                SecuritySubTab::AuditDiff => self
                    .render_security_audit_diff_subtab(pal, ts, cx)
                    .into_any_element(),
            })
    }

    /// 涉密治理 Subtab 1：全景与边界
    fn render_security_overview_subtab(
        &self,
        cur_posture: SecurityPosture,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let posture_cards = [
            (
                SecurityPosture::PublicAirlock,
                IconName::ShieldCheck,
                pal.jade_ok,
                "零真值脱敏",
                "出境前经 NIST FF1 + Aho-Corasick 置换为可逆代号，流式返回本机无感还原。",
            ),
            (
                SecurityPosture::TrustedIntranet,
                IconName::Link2,
                pal.accent,
                "内网直连",
                "仅放行命中白名单 CIDR 网段的局域网私有模型，经 DNS 实时解析硬拦截公网地址。",
            ),
            (
                SecurityPosture::OfflineAirgap,
                IconName::WifiOff,
                pal.amber_warn,
                "纯离线熔断",
                "物理级阻断一切外部网络请求，仅允许本地 DuckDB 与内置沙箱离线计算。",
            ),
        ];

        let (gate2_lbl, gate2_col, cloud_lbl, cloud_col) = match cur_posture {
            SecurityPosture::PublicAirlock => {
                ("FF1 + 代号置换", pal.jade_ok, "云端模型（零真值）", pal.accent)
            }
            SecurityPosture::TrustedIntranet => {
                ("CIDR 白名单放行", pal.accent, "内网私有模型", pal.accent)
            }
            SecurityPosture::OfflineAirgap => {
                ("物理熔断阻断", pal.amber_warn, "外部网络已切断", pal.cinnabar_danger)
            }
        };

        let matrix_rows = [
            (
                "公开",
                pal.ink_secondary,
                pal.surface_subtle,
                "完整明文",
                "原值导出",
                "直传语义统计",
            ),
            (
                "敏感",
                pal.amber_warn,
                pal.amber_soft,
                "原值可读 · 表头黄标",
                "原值导出（可选审阅）",
                "仅送聚合摘要，不传全表原文",
            ),
            (
                "涉密",
                pal.cinnabar_danger,
                pal.cinnabar_soft,
                "本机可读 · 表头红盾",
                "勾选脱敏自动星号掩码",
                "强制 FF1 / ⟨代号⟩ 置换，零真值出境",
            ),
        ];

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // 1. 网络边界三态玻璃卡 + 实时数据流向拓扑
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(14.0))
                    .children(posture_cards.into_iter().enumerate().map(
                        |(i, (posture, icon, tint, title, desc))| {
                            let selected = cur_posture == posture;
                            div()
                                .id(("posture-card", i))
                                .cursor_pointer()
                                .flex_1()
                                .min_w_0()
                                .relative()
                                .overflow_hidden()
                                .p(px(18.0))
                                .rounded(px(15.0))
                                .bg(pal.glass_panel)
                                .border_1()
                                .border_color(if selected {
                                    tint.opacity(0.65)
                                } else {
                                    pal.glass_border
                                })
                                .shadow(pal.glass_panel_shadow(if selected {
                                    Some(tint)
                                } else {
                                    None
                                }))
                                .hover(|s| s.border_color(tint))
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
                                .when(selected, |d| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left(px(18.0))
                                            .right(px(18.0))
                                            .h(px(2.0))
                                            .rounded_full()
                                            .bg(tint),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .size(px(34.0))
                                                .rounded(px(9.5))
                                                .bg(if selected {
                                                    tint.opacity(0.18)
                                                } else {
                                                    pal.glass_pill
                                                })
                                                .border_1()
                                                .border_color(if selected {
                                                    tint.opacity(0.45)
                                                } else {
                                                    pal.glass_border
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(vec_icon(icon, 16.0, tint)),
                                        )
                                        .when(selected, |d| {
                                            d.child(
                                                div()
                                                    .px(px(8.5))
                                                    .py(px(2.5))
                                                    .rounded_full()
                                                    .bg(tint.opacity(0.16))
                                                    .border_1()
                                                    .border_color(tint.opacity(0.40))
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tint)
                                                    .child("运行中"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(ts.title_md)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .text_size(ts.caption)
                                        .line_height(relative(1.55))
                                        .text_color(pal.ink_muted)
                                        .child(desc),
                                )
                        },
                    )),
            )
            // 1.5. Airlock v3 双域盲算合规档位与 k-匿名地板（仅公网空气锁态生效，一键切换）
            .when(cur_posture == SecurityPosture::PublicAirlock, |col| {
                let cur_tier = self.snapshot.settings.airlock_tier;
                let cur_k = self.snapshot.settings.airlock_k_floor;
                col.child(Self::glass_pane(None, pal).child(
                    div().p(px(18.0)).flex().flex_col().gap(px(12.0))
                        .child(div().flex().items_center().justify_between().gap(px(12.0))
                            .child(Self::pane_header("双域涉密盲算档位（Airlock v3）", cur_tier.desc_cn(), pal.jade_ok, pal, ts))
                            .child(div().flex().items_center().gap(px(5.0))
                                .child(div().text_size(px(10.0)).text_color(pal.ink_faint).child("k-匿名地板"))
                                .children([3u32, 5, 10, 20].into_iter().map(|k| {
                                    let on = cur_k == k;
                                    div().id(("k-floor", k as usize)).cursor_pointer().px(px(8.0)).py(px(3.0)).rounded_full()
                                        .bg(if on { pal.jade_soft } else { pal.glass_pill }).border_1()
                                        .border_color(if on { pal.jade_ok } else { pal.glass_border })
                                        .font_family(mono_font_family()).font_features(tabular_nums()).text_size(px(10.0))
                                        .text_color(if on { pal.jade_ok } else { pal.ink_muted })
                                        .on_click(cx.listener(move |this, _, win, cx| { this.apply_action(WorkbenchAction::SetAirlockKFloor(k), "用户", win, cx); }))
                                        .child(format!("k≥{}", k))
                                }))))
                        .child(div().flex().gap(px(8.0)).children(AirlockComplianceTier::ALL.into_iter().enumerate().map(|(ti, t)| {
                            let on = cur_tier == t;
                            div().id(("airlock-tier", ti)).cursor_pointer().flex_1().px(px(12.0)).py(px(8.0)).rounded(px(10.0))
                                .bg(if on { pal.jade_soft } else { pal.surface_subtle }).border_1()
                                .border_color(if on { pal.jade_ok } else { pal.hairline })
                                .hover(|s| s.border_color(pal.jade_ok.opacity(0.6)))
                                .on_click(cx.listener(move |this, _, win, cx| { this.apply_action(WorkbenchAction::SetAirlockComplianceTier(t), "用户", win, cx); }))
                                .child(div().text_size(ts.caption).font_weight(FontWeight::SEMIBOLD).text_color(if on { pal.jade_ok } else { pal.ink_primary }).child(t.label_cn()))
                        }))),
                ))
            })
            // 2. 数据流向全息拓扑 + 三级密级行为矩阵（合并入同一通透玻璃舱，干净有条理）
            .child(
                Self::glass_pane(None, pal)
                    .child(
                        div()
                            .p(px(22.0))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .child(Self::pane_header(
                                "数据流向与三级密级处置规则",
                                "所有置换密钥仅存活于当前内存会话，关闭软件即刻彻底清零",
                                pal.jade_ok,
                                pal,
                                ts,
                            ))
                            // 5 节点流光拓扑条
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Self::flow_node(
                                        "本地库真值",
                                        "DuckDB",
                                        pal.ink_primary,
                                        pal,
                                    ))
                                    .child(Self::flow_arrow(pal.ink_faint))
                                    .child(Self::flow_node("边界核验", "DNS / CIDR", pal.accent, pal))
                                    .child(Self::flow_arrow(gate2_col))
                                    .child(Self::flow_node("出境处理", gate2_lbl, gate2_col, pal))
                                    .child(Self::flow_arrow(cloud_col))
                                    .child(Self::flow_node("推理端点", cloud_lbl, cloud_col, pal))
                                    .child(Self::flow_arrow(
                                        if cur_posture == SecurityPosture::OfflineAirgap {
                                            pal.ink_faint
                                        } else {
                                            pal.jade_ok
                                        },
                                    ))
                                    .child(Self::flow_node(
                                        "结果呈现",
                                        if cur_posture == SecurityPosture::PublicAirlock {
                                            "流式无感还原"
                                        } else {
                                            "本机渲染"
                                        },
                                        pal.jade_ok,
                                        pal,
                                    )),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    // 3×3 透明规则表
                    .child(
                        div()
                            .px(px(22.0))
                            .py(px(10.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_faint)
                            .child(div().w(px(90.0)).child("密级"))
                            .child(div().flex_1().child("本地浏览"))
                            .child(div().flex_1().child("文件导出"))
                            .child(div().flex_1().child("AI 出境对话")),
                    )
                    .children(matrix_rows.into_iter().enumerate().map(
                        |(idx, (lvl, fg, bg, local_b, export_b, ai_b))| {
                            div()
                                .px(px(22.0))
                                .py(px(12.0))
                                .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div().w(px(82.0)).child(
                                        div()
                                            .self_start()
                                            .px(px(9.0))
                                            .py(px(2.5))
                                            .rounded_full()
                                            .bg(bg)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .child(lvl),
                                    ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_secondary)
                                        .child(local_b),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_secondary)
                                        .child(export_b),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(ts.caption)
                                        .font_weight(if idx == 2 {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if idx == 2 { fg } else { pal.ink_secondary })
                                        .child(ai_b),
                                )
                        },
                    )),
            )
            // 3. 双栏 Bento：自定义涉密词库 + 可信内网 CIDR 白名单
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
                                    .p(px(20.0))
                                    .child(self.render_custom_secret_terms_block(pal, ts, cx)),
                            ),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Self::glass_pane(None, pal).child(
                                div()
                                    .p(px(20.0))
                                    .child(self.render_intranet_cidr_block(pal, ts, cx)),
                            ),
                        ),
                    ),
            )
            // 4. 本机常用解密密码本
            .child(
                Self::glass_pane(None, pal).child(
                    div()
                        .p(px(22.0))
                        .child(self.render_vault_password_block(pal, ts, cx)),
                ),
            )
    }

    fn flow_node(title: &'static str, sub: &'static str, tint: Hsla, pal: InkPalette) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.0))
            .py(px(9.0))
            .rounded(px(10.5))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(tint.opacity(0.32))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(3.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(title),
            )
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(10.0))
                    .text_color(tint)
                    .child(sub),
            )
    }

    fn flow_arrow(col: Hsla) -> Div {
        div()
            .flex_shrink_0()
            .text_size(px(12.0))
            .font_weight(FontWeight::BOLD)
            .text_color(col)
            .child("→")
    }

    fn render_intranet_cidr_block(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cidrs = self.snapshot.settings.llm_config.intranet_cidr_whitelist.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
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
                                    .child("可信内网 CIDR 白名单"),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child("内网直连态下严格校验 DNS 解析 IP 归属"),
                            ),
                    )
                    .child(
                        div()
                            .id("cidr-reset-default")
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .text_color(pal.ink_muted)
                            .hover(|s| s.text_color(pal.accent))
                            .on_click(cx.listener(|this, _, win, cx| {
                                let mut cfg = this.snapshot.settings.llm_config.clone();
                                cfg.intranet_cidr_whitelist = vec![
                                    "127.0.0.0/8".into(),
                                    "10.0.0.0/8".into(),
                                    "172.16.0.0/12".into(),
                                    "192.168.0.0/16".into(),
                                ];
                                this.apply_action(
                                    WorkbenchAction::UpdateLlmConfig {
                                        config: cfg,
                                        api_key: None,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                                this.show_ephemeral_toast("已恢复标准 RFC1918 内网白名单", cx);
                            }))
                            .child("重置默认"),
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
                            .font_family(mono_font_family())
                            .child(Input::new(&self.control.intranet_cidr_input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("pref-add-cidr")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(13.0))
                            .rounded(px(9.5))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border)
                            .hover(|s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent)
                            .on_click(cx.listener(|this, _, win, cx| {
                                let raw = this.control.intranet_cidr_input.read(cx).value().trim().to_string();
                                if raw.is_empty() {
                                    return;
                                }
                                let mut cfg = this.snapshot.settings.llm_config.clone();
                                if !cfg.intranet_cidr_whitelist.contains(&raw) {
                                    cfg.intranet_cidr_whitelist.push(raw);
                                    this.apply_action(
                                        WorkbenchAction::UpdateLlmConfig {
                                            config: cfg,
                                            api_key: None,
                                        },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }
                                this.control.intranet_cidr_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                            }))
                            .child(vec_icon(IconName::Plus, 11.5, pal.accent))
                            .child("添加"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.0))
                    .children(cidrs.into_iter().enumerate().map(|(i, cidr)| {
                        let rm_cidr = cidr.clone();
                        div()
                            .id(("cidr-chip", i))
                            .px(px(10.0))
                            .py(px(4.5))
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .font_family(mono_font_family())
                            .text_size(px(10.5))
                            .text_color(pal.accent)
                            .child(cidr)
                            .child(
                                div()
                                    .id(("cidr-rm", i))
                                    .cursor_pointer()
                                    .p(px(1.5))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let mut cfg = this.snapshot.settings.llm_config.clone();
                                        cfg.intranet_cidr_whitelist.retain(|c| c != &rm_cidr);
                                        this.apply_action(
                                            WorkbenchAction::UpdateLlmConfig {
                                                config: cfg,
                                                api_key: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 10.0, pal.ink_muted)),
                            )
                    })),
            )
    }

    /// 涉密治理 Subtab 2：库表密级雷达（统一精工搜索仪 + 透明玻璃列清单 + 原位改级）
    fn render_security_asset_radar_subtab(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = self.control.asset_radar_search_input.read(cx).value().trim().to_string();
        let mut secret_n = 0usize;
        let mut sens_n = 0usize;
        let mut pub_n = 0usize;
        for it in &self.control.asset_radar_items {
            match it.sensitivity {
                SensitivityLevel::Secret => secret_n += 1,
                SensitivityLevel::Sensitive => sens_n += 1,
                SensitivityLevel::Public => pub_n += 1,
            }
        }
        let total_cols = self.control.asset_radar_items.len();

        let filtered: Vec<_> = self
            .control.asset_radar_items
            .iter()
            .filter(|it| {
                if query.is_empty() {
                    true
                } else {
                    matches_pinyin_query(&it.table_ref.name, "", "", &query)
                        || matches_pinyin_query(&it.column_name, "", "", &query)
                        || it.reason_cn.to_lowercase().contains(&query.to_lowercase())
                }
            })
            .cloned()
            .collect();
        let filtered_len = filtered.len();

        Self::glass_pane(None, pal)
            // 顶部统计与精工毛玻璃搜索仪工具条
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
                                        this.show_ephemeral_toast("已完成全库字段密级扫描", cx);
                                    }))
                                    .child(vec_icon(IconName::RefreshCw, 12.0, pal.accent))
                                    .child("重新扫描"),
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
            // 扫描清单
            .child(
                div()
                    .max_h(px(480.0))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .when(filtered.is_empty(), |d| {
                        d.p(px(32.0))
                            .items_center()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child(if self.control.asset_radar_items.is_empty() {
                                "当前工作台暂无数据表。导入数据或载入示例数据集后，此处将自动透视每一列的识别依据。"
                            } else {
                                "未匹配到符合筛选条件的字段"
                            })
                    })
                    .children(filtered.into_iter().enumerate().map(|(i, item)| {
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
                        div()
                            .id(("radar-row", i))
                            .px(px(22.0))
                            .py(px(11.0))
                            .when(i > 0, |d| d.border_t_1().border_color(pal.hairline))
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
                                                item.table_ref.name, item.data_type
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
                                        } else if item.sensitivity == SensitivityLevel::Secret {
                                            pal.cinnabar_soft
                                        } else if item.sensitivity == SensitivityLevel::Sensitive {
                                            pal.amber_soft
                                        } else {
                                            pal.glass_pill
                                        })
                                        .text_size(px(10.5))
                                        .text_color(if item.is_user_override {
                                            pal.pulse
                                        } else if item.sensitivity == SensitivityLevel::Secret {
                                            pal.cinnabar_danger
                                        } else if item.sensitivity == SensitivityLevel::Sensitive {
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
                                    .children(levels.into_iter().map(|(lvl, lbl, fg, bg)| {
                                        let active = item.sensitivity == lvl;
                                        let tref = item.table_ref.clone();
                                        let cname = item.column_name.clone();
                                        div()
                                            .id((
                                                SharedString::from(format!(
                                                    "radar-lvl-{}-{}",
                                                    i,
                                                    lvl.label_cn()
                                                )),
                                                i,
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
                                            .text_color(if active { fg } else { pal.ink_faint })
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.apply_action(
                                                    WorkbenchAction::SetColumnSensitivity {
                                                        table: tref.clone(),
                                                        column: cname.clone(),
                                                        level: lvl,
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                                this.refresh_asset_radar(cx);
                                            }))
                                            .child(lbl)
                                    })),
                            )
                    })),
            )
    }

    /// 涉密治理 Subtab 3：零消耗脱敏实测沙盘 + 全新量子空气锁并排对照
    fn render_security_simulator_subtab(
        &self,
        cur_posture: SecurityPosture,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sample_text = self.control.airlock_sim_input.read(cx).value().to_string();
        let custom_terms = &self.snapshot.settings.custom_secret_terms;
        let sim_key = format!(
            "{}\x1f{}\x1f{}",
            sample_text,
            self.control.airlock_sim_entities.len(),
            custom_terms.join("\x1e")
        );
        let (report, roundtrip_ok) = {
            let mut cache = self.control.airlock_sim_cache.lock();
            if let Some((cached_key, cached_rep, cached_ok)) = cache.as_ref()
                && cached_key == &sim_key
            {
                (cached_rep.clone(), *cached_ok)
            } else {
                let mut entities = self.control.airlock_sim_entities.clone();
                for (cat, val) in [
                    ("人名", "王建国"),
                    ("人名", "李明华"),
                    ("人名", "张伟"),
                    ("单位", "星海精密研究院"),
                ] {
                    if !entities.iter().any(|(_, v)| v == val) {
                        entities.push((cat.to_string(), val.to_string()));
                    }
                }
                let (rep, ok) = simulate_airlock_mask(
                    &sample_text,
                    SecurityPosture::PublicAirlock,
                    &entities,
                    custom_terms,
                );
                *cache = Some((sim_key, rep.clone(), ok));
                (rep, ok)
            }
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                Self::glass_pane(Some(pal.jade_ok), pal).child(
                    div()
                        .p(px(22.0))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .child(Self::pane_header(
                                    "量子空气锁 · 零消耗实测沙盘",
                                    "纯本机内存即时演算 FF1 与代号置换，绝不触发外部网络请求",
                                    pal.jade_ok,
                                    pal,
                                    ts,
                                ))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("sim-sample-real-db")
                                                .cursor_pointer()
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.88))
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    let kernel = this.kernel.clone();
                                                    this.refresh_asset_radar(cx);
                                                    cx.spawn_in(win, async move |this, cx| {
                                                        let sentence = kernel
                                                            .call(|k| k.sample_secret_row_sentence())
                                                            .await
                                                            .ok()
                                                            .flatten();
                                                        let _ = this.update_in(cx, |this, win, cx| {
                                                            match sentence {
                                                                Some(s) => {
                                                                    this.control.airlock_sim_input.update(
                                                                        cx,
                                                                        |st, cx| {
                                                                            st.set_value(s, win, cx)
                                                                        },
                                                                    );
                                                                    this.show_ephemeral_toast(
                                                                        "已抽取当前库真实涉密行作为测试样本",
                                                                        cx,
                                                                    );
                                                                }
                                                                None => {
                                                                    this.show_ephemeral_toast(
                                                                        "当前库暂无涉密列样本，已保留默认测试句",
                                                                        cx,
                                                                    );
                                                                }
                                                            }
                                                        });
                                                    })
                                                    .detach();
                                                }))
                                                .child("抽取当前库真实样本"),
                                        )
                                        .child(
                                            div()
                                                .id("sim-sample-preset")
                                                .cursor_pointer()
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .hover(|s| s.border_color(pal.accent_border))
                                                .text_size(px(11.0))
                                                .text_color(pal.ink_secondary)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    let demo = "请核查王建国（身份证 33010619850612341X，手机 13812345678，银行卡 6222021202001234567）在星海精密研究院的补贴发放记录。";
                                                    this.control.airlock_sim_input.update(cx, |st, cx| {
                                                        st.set_value(demo, win, cx);
                                                    });
                                                }))
                                                .child("政务标准样例"),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_h(px(74.0))
                                .p(px(12.0))
                                .rounded(px(11.0))
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.glass_border)
                                .text_size(ts.body)
                                .text_color(pal.ink_primary)
                                .child(Textarea::new(&self.control.airlock_sim_input).appearance(false)),
                        )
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
                                        .px(px(11.0))
                                        .py(px(4.5))
                                        .rounded_full()
                                        .bg(if roundtrip_ok {
                                            pal.jade_soft
                                        } else {
                                            pal.cinnabar_soft
                                        })
                                        .border_1()
                                        .border_color(if roundtrip_ok {
                                            pal.jade_ok.opacity(0.35)
                                        } else {
                                            pal.cinnabar_danger.opacity(0.35)
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if roundtrip_ok {
                                            pal.jade_ok
                                        } else {
                                            pal.cinnabar_danger
                                        })
                                        .child(vec_icon(
                                            if roundtrip_ok {
                                                IconName::CircleCheck
                                            } else {
                                                IconName::TriangleAlert
                                            },
                                            12.5,
                                            if roundtrip_ok {
                                                pal.jade_ok
                                            } else {
                                                pal.cinnabar_danger
                                            },
                                        ))
                                        .child(if roundtrip_ok {
                                            "逐字符流式还原校验：100% 字节无损一致"
                                        } else {
                                            "还原校验存在差异"
                                        }),
                                )
                                .when(cur_posture != SecurityPosture::PublicAirlock, |d| {
                                    d.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.amber_warn)
                                            .child(format!(
                                                "注：当前系统处于「{}」，沙盘按「零真值脱敏」演算预览",
                                                cur_posture.badge_label()
                                            )),
                                    )
                                }),
                        ),
                ),
            )
            // 全新量子空气锁并排对照画板
            .child(render_airlock_diff_view(&report, true, pal, ts))
    }

    /// 涉密治理 Subtab 4：出境审计 Diff（透明毛玻璃主从双栏控制台）
    fn render_security_audit_diff_subtab(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let logs = self.snapshot.airlock_audit_logs.clone();
        let chain_ok = self.snapshot.airlock_chain_intact;
        let selected_id = self
            .control.selected_audit_log_id
            .filter(|id| logs.iter().any(|r| r.id == *id))
            .or_else(|| logs.first().map(|r| r.id));
        let active_rec = selected_id.and_then(|id| logs.iter().find(|r| r.id == id).cloned());

        Self::glass_pane(None, pal)
            .child(
                div()
                    .px(px(22.0))
                    .py(px(14.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(
                                IconName::ShieldCheck,
                                14.0,
                                if chain_ok {
                                    pal.jade_ok
                                } else {
                                    pal.cinnabar_danger
                                },
                            ))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if chain_ok {
                                        pal.jade_ok
                                    } else {
                                        pal.cinnabar_danger
                                    })
                                    .child(if chain_ok {
                                        format!("SHA-256 防篡改审计链完整（共 {} 笔记录）", logs.len())
                                    } else {
                                        "警告：检测到审计链哈希不连续".to_string()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(
                                [
                                    (AuditReportFormat::Markdown, "audit-export-md-btn", "导出报告 MD"),
                                    (AuditReportFormat::Json, "audit-export-json-btn", "导出 JSON"),
                                ]
                                .into_iter()
                                .map(|(fmt, id, lbl)| {
                                    div()
                                        .id(id)
                                        .cursor_pointer()
                                        .px(px(11.0))
                                        .py(px(4.5))
                                        .rounded_full()
                                        .bg(pal.glass_pill)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .hover(|s| s.border_color(pal.accent_border).text_color(pal.accent))
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_secondary)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let kernel = this.kernel.clone();
                                            this.tasks.export_slot.replace(cx.spawn(async move |this, cx| {
                                                let res = cx
                                                    .background_executor()
                                                    .spawn(async move {
                                                        kernel.export_airlock_audit_report_to_desktop_blocking(fmt)
                                                    })
                                                    .await;
                                                let _ = this.update(cx, |this, cx| match res {
                                                    Ok(r) => {
                                                        let fname = r.path.file_name().and_then(|n| n.to_str()).unwrap_or("审计报告");
                                                        let verdict = if r.chain_intact { "哈希链完整" } else { "警告：链异常" };
                                                        this.show_ephemeral_toast(
                                                            format!("已导出至桌面「{}」（{} 笔 · {}）", fname, r.record_count, verdict),
                                                            cx,
                                                        );
                                                    }
                                                    Err(e) => this.show_error_toast(format!("导出审计报告失败：{}", e), cx),
                                                });
                                            }));
                                        }))
                                        .child(lbl)
                                }),
                            )
                            .when(!logs.is_empty(), |row| {
                                row.child(
                                    div()
                                        .id("audit-clear-all-btn")
                                        .cursor_pointer()
                                        .px(px(11.0))
                                        .py(px(4.5))
                                        .rounded_full()
                                        .bg(pal.glass_pill)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .hover(|s| {
                                            s.border_color(pal.cinnabar_danger)
                                                .text_color(pal.cinnabar_danger)
                                        })
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_muted)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.control.selected_audit_log_id = None;
                                            this.control.session_airlock_diffs.clear();
                                            this.apply_action(
                                                WorkbenchAction::ClearAirlockAuditLogs,
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast("已清空出境审计记录", cx);
                                        }))
                                        .child("清空审计记录"),
                                )
                            }),
                    ),
            )
            .child(if logs.is_empty() {
                div()
                    .p(px(42.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(vec_icon(IconName::ShieldCheck, 26.0, pal.jade_ok))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child("尚无出境网络审计记录"),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child("每次调用外部大模型后，实际发往网卡的脱敏载荷、FF1 置换数与 SHA-256 链式签名均会留痕于此。"),
                    )
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .min_h(px(460.0))
                    .flex()
                    .child(
                        div()
                            .w(px(268.0))
                            .flex_shrink_0()
                            .max_h(px(540.0))
                            .overflow_y_scrollbar()
                            .border_r_1()
                            .border_color(pal.hairline)
                            .p(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(logs.iter().enumerate().map(|(i, rec)| {
                                let is_sel = selected_id == Some(rec.id);
                                let rid = rec.id;
                                let (clock, day) = format_audit_timestamp(rec.ts / 1000);
                                div()
                                    .id(("audit-master-item", i))
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(10.0))
                                    .rounded(px(10.0))
                                    .bg(if is_sel {
                                        pal.accent_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if is_sel {
                                        pal.accent_border
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .hover(|s| {
                                        if is_sel {
                                            s
                                        } else {
                                            s.bg(pal.surface_hover.opacity(0.55))
                                        }
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.control.selected_audit_log_id = Some(rid);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.5))
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .size(px(5.5))
                                                            .flex_shrink_0()
                                                            .rounded_full()
                                                            .bg(if rec.blocked {
                                                                pal.amber_warn
                                                            } else {
                                                                pal.jade_ok
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(rec.model.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_faint)
                                                    .child(clock),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(10.0))
                                            .child(
                                                div()
                                                    .text_color(if rec.blocked {
                                                        pal.amber_warn
                                                    } else {
                                                        pal.jade_ok
                                                    })
                                                    .child(if rec.blocked {
                                                        "物理阻断".to_string()
                                                    } else {
                                                        format!(
                                                            "FF1×{} · 代号×{}",
                                                            rec.fpe_count, rec.entity_count
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div().text_color(pal.ink_faint).child(day),
                                            ),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_h(px(540.0))
                            .overflow_y_scrollbar()
                            .p(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .when_some(active_rec, |col, rec| {
                                let (clock, day) = format_audit_timestamp(rec.ts / 1000);
                                let short_entry: String = rec.entry_hash.chars().take(16).collect();
                                let short_prev: String = rec.prev_hash.chars().take(16).collect();
                                let session_diff = self
                                    .control.session_airlock_diffs
                                    .iter()
                                    .rev()
                                    .find(|(_, d)| {
                                        d.fpe_count == rec.fpe_count
                                            && d.entity_count == rec.entity_count
                                            && d.posture == rec.posture
                                    })
                                    .map(|(_, d)| d.clone());

                                col.child(
                                    div()
                                        .pb(px(12.0))
                                        .border_b_1()
                                        .border_color(pal.hairline)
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
                                                        .text_size(ts.title_md)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.ink_primary)
                                                        .child(format!(
                                                            "{} · {}",
                                                            rec.provider, rec.model
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .px(px(9.0))
                                                        .py(px(2.5))
                                                        .rounded_full()
                                                        .bg(if rec.blocked {
                                                            pal.amber_soft
                                                        } else {
                                                            pal.jade_soft
                                                        })
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(if rec.blocked {
                                                            pal.amber_warn
                                                        } else {
                                                            pal.jade_ok
                                                        })
                                                        .child(if rec.blocked {
                                                            "已物理阻断"
                                                        } else {
                                                            rec.posture.badge_label()
                                                        }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_muted)
                                                .child(format!(
                                                    "{}  ·  {} {}",
                                                    rec.endpoint, day, clock
                                                )),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!(
                                                    "SHA-256：#{}  ←  上笔 #{}",
                                                    short_entry, short_prev
                                                )),
                                        )
                                        .when_some(rec.block_reason.clone(), |d, reason| {
                                            d.child(
                                                div()
                                                    .text_size(ts.caption)
                                                    .text_color(pal.amber_warn)
                                                    .child(format!("拦截原因：{}", reason)),
                                            )
                                        }),
                                )
                                .child(if let Some(diff) = session_diff {
                                    render_airlock_diff_view(&diff, false, pal, ts)
                                } else {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(pal.jade_ok)
                                                .child("零明文落盘保障：历史会话真值已随上次退出清零，以下为审计链封存的实际出境脱敏摘要。"),
                                        )
                                        .child(
                                            div()
                                                .p(px(14.0))
                                                .rounded(px(11.0))
                                                .bg(pal.glass_panel_soft)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .font_family(mono_font_family())
                                                .text_size(px(11.0))
                                                .line_height(relative(1.65))
                                                .text_color(pal.ink_secondary)
                                                .child(rec.masked_payload_preview),
                                        )
                                        .into_any_element()
                                })
                            }),
                    )
                    .into_any_element()
            })
    }
}
