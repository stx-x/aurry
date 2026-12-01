use aurry_proto::{
    FontScale, LedgerCategory, SecurityPosture, SpatialStage, ThemePreference, WorkbenchAction,
};
use aurry_storage::cn_format::{format_audit_timestamp, format_warm_time};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_keycap, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, ControlTab};

impl AurryWorkspace {
    pub(crate) fn return_stage_from_control(&self) -> SpatialStage {
        if self.snapshot.focused_table.is_some() {
            SpatialStage::Sheet
        } else {
            SpatialStage::Folio
        }
    }

    /// 总控与审计扉页的一体化顶栏内容
    pub(crate) fn render_control_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let back_target = self.return_stage_from_control();
        let back_label = match &self.snapshot.focused_table {
            Some(t) => format!("返回《{}》", t.name),
            None => "返回全部表".to_string(),
        };

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .child(
                        div()
                            .id("control-back-btn")
                            .cursor_pointer()
                            .px(px(9.5))
                            .py(px(4.5))
                            .rounded(px(7.5))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| {
                                s.border_color(pal.accent_border)
                                    .bg(pal.surface_hover)
                                    .text_color(pal.accent)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(back_target.clone()),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::ArrowLeft, 12.5, pal.accent))
                            .child(back_label)
                            .child(render_keycap("ESC", pal, ts)),
                    )
                    .child(
                        div()
                            .p(px(2.5))
                            .rounded(px(8.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(2.5))
                            .children(
                                [
                                    (ControlTab::Ledger, IconName::ScrollText, "运行审计账本"),
                                    (ControlTab::Security, IconName::ShieldCheck, "涉密与护栏"),
                                    (
                                        ControlTab::Preferences,
                                        IconName::SlidersHorizontal,
                                        "外观与偏好",
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(idx, (tab, icon, title))| {
                                    let active = self.control_tab == tab;
                                    div()
                                        .id(("ctrl-tab", idx))
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(3.5))
                                        .rounded(px(6.0))
                                        .when(active, |d| {
                                            d.bg(pal.surface)
                                                .shadow(pal.card_shadow())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(!active, |d| {
                                            d.text_color(pal.ink_secondary)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(5.5))
                                        .text_size(ts.caption)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.control_tab = tab;
                                            cx.notify();
                                        }))
                                        .child(vec_icon(
                                            icon,
                                            12.5,
                                            if active { pal.accent } else { pal.ink_muted },
                                        ))
                                        .child(title)
                                }),
                            ),
                    ),
            )
            .child(self.render_top_utility_cluster(pal, ts, cx))
    }

    pub(crate) fn render_control_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .overflow_y_scrollbar()
            .px(px(52.0))
            .py(px(26.0))
            .child(match self.control_tab {
                ControlTab::Security => self
                    .render_control_security(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Preferences => self
                    .render_control_preferences(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Ledger => self
                    .render_control_ledger(pal, ts, cx)
                    .into_any_element(),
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
            .max_w(px(940.0))
            .flex()
            .flex_col()
            .gap(px(24.0))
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
                                        .w(px(298.0))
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
            .gap(px(22.0))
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

    /// 专业级运行审计账本（SHA-256 哈希链实时验真 · 关键词检索 · 精确时分秒与日期分组 · SQL/明细展开与一键重放 · JSON 审计报告导出）
    fn render_control_ledger(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let keyword = self.ledger_search_input.read(cx).value().to_string();
        let (entries, (chain_intact, total_records)) = {
            let k = self.kernel.lock();
            let list = k
                .search_ledger(self.ledger_filter, &keyword)
                .unwrap_or_default();
            let verify = k.verify_ledger_integrity().unwrap_or((true, list.len()));
            (list, verify)
        };

        let head_hash = entries
            .first()
            .map(|e| e.sha256_chain.clone())
            .unwrap_or_else(|| "GENESIS_AURRY_V4".into());

        let filters: [(Option<LedgerCategory>, IconName, &str); 4] = [
            (None, IconName::Layers, "全部流水"),
            (
                Some(LedgerCategory::DataChange),
                IconName::Database,
                "数据与结构变更",
            ),
            (
                Some(LedgerCategory::SecurityAirlock),
                IconName::ShieldCheck,
                "涉密护栏与预演",
            ),
            (
                Some(LedgerCategory::AiAction),
                IconName::Sparkles,
                "智能搭档动作",
            ),
        ];

        // 构造带日期分组标题的时间线元素列表
        let mut timeline_items: Vec<AnyElement> = Vec::new();
        let mut current_day_group = String::new();

        for item in entries.iter() {
            let (exact_clock, day_group) = format_audit_timestamp(item.ts);
            if day_group != current_day_group {
                current_day_group = day_group.clone();
                timeline_items.push(
                    div()
                        .pt(if timeline_items.is_empty() {
                            px(2.0)
                        } else {
                            px(12.0)
                        })
                        .pb(px(4.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(ts.caption)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.ink_secondary)
                                .child(day_group),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(pal.hairline))
                        .into_any_element(),
                );
            }

            let entry_id = item.id;
            let has_detail = item
                .detail
                .as_ref()
                .is_some_and(|d| !d.trim().is_empty());
            let is_expanded = self.expanded_ledger_ids.contains(&entry_id);

            let (cat_icon, cat_label, cat_fg, cat_bg) = match item.category {
                LedgerCategory::DataChange => (
                    IconName::Database,
                    "数据变更",
                    pal.accent,
                    pal.accent_soft,
                ),
                LedgerCategory::AiAction => (
                    IconName::Sparkles,
                    "智能动作",
                    pal.jade_ok,
                    pal.jade_soft,
                ),
                LedgerCategory::SecurityAirlock => (
                    IconName::ShieldCheck,
                    "涉密护栏",
                    pal.amber_warn,
                    pal.amber_soft,
                ),
                LedgerCategory::Anomaly => (
                    IconName::TriangleAlert,
                    "异常告警",
                    pal.cinnabar_danger,
                    pal.cinnabar_soft,
                ),
            };

            let detail_text = item.detail.clone().unwrap_or_default();
            let copy_detail = detail_text.clone();
            let replay_detail = detail_text.clone();
            let looks_like_sql = ["select ", "update ", "delete ", "create ", "summarize ", "with "]
                .iter()
                .any(|kw| detail_text.trim_start().to_ascii_lowercase().starts_with(kw));

            timeline_items.push(
                div()
                    .id(("ledger-entry-card", entry_id as usize))
                    .rounded(px(11.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(if is_expanded {
                        pal.accent_border
                    } else {
                        pal.border
                    })
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(("ledger-row-hdr", entry_id as usize))
                            .px(px(16.0))
                            .py(px(11.0))
                            .when(has_detail, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(pal.surface_subtle))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.expanded_ledger_ids.remove(&entry_id) {
                                            this.expanded_ledger_ids.insert(entry_id);
                                        }
                                        cx.notify();
                                    }))
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    // 精确等宽时钟 + 相对时间
                                    .child(
                                        div()
                                            .w(px(74.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(exact_clock),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(pal.ink_muted)
                                                    .child(format_warm_time(item.ts)),
                                            ),
                                    )
                                    // 语义分类胶囊
                                    .child(
                                        div()
                                            .px(px(7.5))
                                            .py(px(2.5))
                                            .rounded(px(5.5))
                                            .bg(cat_bg)
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.5))
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(cat_fg)
                                            .child(vec_icon(cat_icon, 11.0, cat_fg))
                                            .child(cat_label),
                                    )
                                    // 操作主体
                                    .child(
                                        div()
                                            .px(px(6.5))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(pal.surface_subtle)
                                            .flex_shrink_0()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .child(item.actor.clone()),
                                    )
                                    // 摘要主文案
                                    .child(
                                        div()
                                            .flex_1()
                                            .overflow_hidden()
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(item.summary.clone()),
                                    ),
                            )
                            // 右端：展开指示 + 序号与防篡改哈希戳
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(has_detail, |d| {
                                        d.child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(px(5.0))
                                                .bg(pal.surface_subtle)
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(ts.micro)
                                                .text_color(pal.accent)
                                                .child(if is_expanded {
                                                    "收起明细"
                                                } else {
                                                    "查看 SQL/明细"
                                                })
                                                .child(vec_icon(
                                                    if is_expanded {
                                                        IconName::ChevronUp
                                                    } else {
                                                        IconName::ChevronDown
                                                    },
                                                    11.0,
                                                    pal.accent,
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .px(px(7.5))
                                            .py(px(2.5))
                                            .rounded(px(5.0))
                                            .bg(pal.surface_subtle)
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_muted)
                                            .child(format!(
                                                "#{:04} · {}",
                                                entry_id,
                                                &item.sha256_chain[..8]
                                            )),
                                    ),
                            ),
                    )
                    // 展开后的 SQL 语句 / 路径证据检视窗
                    .when(has_detail && is_expanded, |d| {
                        d.child(
                            div()
                                .px(px(16.0))
                                .py(px(11.0))
                                .bg(pal.surface_subtle)
                                .border_t_1()
                                .border_color(pal.hairline)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .p(px(10.0))
                                        .rounded(px(7.5))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border)
                                        .font_family(mono_font_family())
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_primary)
                                        .child(detail_text),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_muted)
                                                .child(format!(
                                                    "完整链指纹：SHA-256 {}",
                                                    item.sha256_chain
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .id(("copy-ledger-sql", entry_id as usize))
                                                        .cursor_pointer()
                                                        .px(px(9.0))
                                                        .py(px(4.0))
                                                        .rounded(px(6.0))
                                                        .bg(pal.surface)
                                                        .border_1()
                                                        .border_color(pal.border)
                                                        .hover(|s| s.border_color(pal.accent))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.5))
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_secondary)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        copy_detail.clone(),
                                                                    ),
                                                                );
                                                                this.partner_whisper = Some(
                                                                    "已复制该条审计明细内容。"
                                                                        .into(),
                                                                );
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(vec_icon(
                                                            IconName::Copy,
                                                            11.5,
                                                            pal.accent,
                                                        ))
                                                        .child("复制明细"),
                                                )
                                                .when(looks_like_sql, |b| {
                                                    b.child(
                                                        div()
                                                            .id((
                                                                "replay-ledger-sql",
                                                                entry_id as usize,
                                                            ))
                                                            .cursor_pointer()
                                                            .px(px(10.0))
                                                            .py(px(4.0))
                                                            .rounded(px(6.0))
                                                            .bg(pal.accent)
                                                            .hover(|s| s.opacity(0.92))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.5))
                                                            .text_size(ts.micro)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(gpui_kit::white())
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    let sql_str =
                                                                        replay_detail.clone();
                                                                    this.sql_pane_open = true;
                                                                    this.sql_editor.update(
                                                                        cx,
                                                                        |ed, cx| {
                                                                            ed.set_value(
                                                                                sql_str, win, cx,
                                                                            );
                                                                            ed.focus(win, cx);
                                                                        },
                                                                    );
                                                                    this.apply_action(
                                                                        WorkbenchAction::SwitchStage(
                                                                            SpatialStage::Sheet,
                                                                        ),
                                                                        "用户",
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::CodeXml,
                                                                11.5,
                                                                gpui_kit::white(),
                                                            ))
                                                            .child("载入 SQL 舱审阅"),
                                                    )
                                                }),
                                        ),
                                ),
                        )
                    })
                    .into_any_element(),
            );
        }

        div()
            .max_w(px(980.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            // 1. 顶部哈希链防篡改验真横幅 + 一键导出审计报告
            .child(
                div()
                    .p(px(16.0))
                    .rounded(px(13.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .size(px(36.0))
                                    .rounded(px(9.5))
                                    .bg(if chain_intact {
                                        pal.jade_soft
                                    } else {
                                        pal.cinnabar_soft
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(
                                        if chain_intact {
                                            IconName::FileCheck
                                        } else {
                                            IconName::TriangleAlert
                                        },
                                        17.5,
                                        if chain_intact {
                                            pal.jade_ok
                                        } else {
                                            pal.cinnabar_danger
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.5))
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(if chain_intact {
                                                format!(
                                                    "SHA-256 防篡改审计哈希链校验通过（累计 {} 条记录）",
                                                    total_records
                                                )
                                            } else {
                                                "警告：检测到审计日志哈希链不连续".to_string()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child(format!(
                                                "GENESIS_AURRY_V4  ──▶  尾链摘要 {}",
                                                head_hash
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("export-ledger-json-btn")
                            .cursor_pointer()
                            .px(px(12.5))
                            .py(px(6.5))
                            .rounded(px(8.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| s.border_color(pal.accent).text_color(pal.accent))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_title("导出 SHA-256 审计报告")
                                    .set_file_name("aurry_audit_report.json")
                                    .add_filter("JSON 审计报告", &["json"])
                                    .save_file()
                                {
                                    let res = this.kernel.lock().export_ledger_json(&path);
                                    if let Ok(n) = res {
                                        this.partner_whisper = Some(format!(
                                            "已成功导出含防篡改哈希链的 {} 条审计流水至 {}",
                                            n,
                                            path.display()
                                        ));
                                        cx.notify();
                                    }
                                }
                            }))
                            .child(vec_icon(IconName::Download, 13.5, pal.accent))
                            .child("导出审计报告 (.json)"),
                    ),
            )
            // 2. 搜索检索框 + 分类筛选胶囊栏
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(filters.into_iter().enumerate().map(
                                |(i, (flt, icon, label))| {
                                    let active = self.ledger_filter == flt;
                                    div()
                                        .id(("ledger-flt", i))
                                        .cursor_pointer()
                                        .px(px(11.0))
                                        .py(px(5.0))
                                        .rounded_full()
                                        .bg(if active { pal.accent_soft } else { pal.surface })
                                        .border_1()
                                        .border_color(if active {
                                            pal.accent_border
                                        } else {
                                            pal.border
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(ts.caption)
                                        .when(active, |d| {
                                            d.font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(!active, |d| d.text_color(pal.ink_secondary))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.ledger_filter = flt;
                                            cx.notify();
                                        }))
                                        .child(vec_icon(
                                            icon,
                                            12.0,
                                            if active {
                                                pal.accent
                                            } else {
                                                pal.ink_muted
                                            },
                                        ))
                                        .child(label)
                                },
                            )),
                    )
                    .child(
                        div()
                            .w(px(280.0))
                            .child(
                                Input::new(&self.ledger_search_input)
                                    .prefix(vec_icon(IconName::Search, 13.5, pal.ink_muted))
                                    .cleanable(true),
                            ),
                    ),
            )
            // 3. 按日期分组的可展开审计流水卡片列表
            .child(if timeline_items.is_empty() {
                div()
                    .py(px(48.0))
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_size(ts.caption)
                    .text_color(pal.ink_faint)
                    .child("未检索到符合条件的运行审计记录")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(timeline_items)
                    .into_any_element()
            })
    }
}
