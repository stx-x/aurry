use aurry_agent::simulate_airlock_mask;
use aurry_proto::{
    AssistantStyle, FolioViewMode, LlmProviderPreset, ReasoningEffort, SecurityPosture,
    SensitivityLevel, SpatialStage, ThemePreference, ToolApprovalMode, WorkbenchAction,
    format_token_count_short,
};
use aurry_storage::cn_format::{format_audit_timestamp, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::render_airlock_diff_view;
use crate::ascii_pond::render_ambient_pond_entity;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    local_font_families, mono_font_family, render_precision_search_box,
    resolve_editor_font_family, tabular_nums, vec_icon,
};
use crate::workspace::{AurryWorkspace, ControlSection};

/// 涉密护栏治理中心四大透明治理子视图
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SecuritySubTab {
    #[default]
    Overview,
    AssetRadar,
    Simulator,
    AuditDiff,
}

impl AurryWorkspace {
    /// 偏好设置页顶栏（返回直达业务基准页，点库名直回全部表）
    pub(crate) fn render_control_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let return_target = self.safe_base_stage();
        let return_label = match return_target {
            SpatialStage::ImportStaging => "返回导入预览",
            SpatialStage::ExportStaging => "返回批量导出",
            SpatialStage::Sheet => "返回数据表",
            _ => "返回库表",
        };
        let db_title = self.snapshot.workspace_kind.display_title();

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(8.5))
                    .child(
                        div()
                            .id("control-return-btn")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(9.5))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| {
                                s.border_color(pal.accent_border)
                                    .bg(pal.surface_hover)
                                    .text_color(pal.ink_primary)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.font_picker_open = false;
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(return_target.clone()),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::ArrowLeft, 12.5, pal.accent))
                            .child(return_label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .id("control-crumb-db-folio")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .max_w(px(180.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .px(px(6.5))
                            .py(px(3.0))
                            .rounded(px(5.5))
                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.font_picker_open = false;
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(db_title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child("偏好设置"),
                    ),
            )
            .child(self.render_top_utility_cluster(pal, ts, cx))
    }

    /// 科幻悬浮毛玻璃空间设置控制台（全屏活体锦鲤池塘 + 悬浮星轨顶部总控坞 + 透明光谱玻璃舱）
    pub(crate) fn render_control_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_sec = self.control_section;
        let pond_on = self.snapshot.settings.ambient_pond_enabled;

        div()
            .size_full()
            .relative()
            .bg(pal.canvas)
            .overflow_hidden()
            // 全屏活体 ASCII 锦鲤池塘（独立实体渲染，点击留白水面可投喂激起涟漪）
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.40,
                    cx,
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.snapshot.settings.ambient_pond_enabled {
                        let x = f32::from(ev.position.x);
                        let y = (f32::from(ev.position.y) - 42.0).max(0.0);
                        this.pond.lock().feed_at(x, y);
                        this.pond_view.update(cx, |_, cx| cx.notify());
                    }
                }),
            )
            // 居中宽幅通透悬浮滚动画布（左右留出锦鲤游弋空间，告别僵硬不透明侧栏）
            .child(
                div()
                    .size_full()
                    .overflow_y_scrollbar()
                    .px(px(36.0))
                    .pt(px(24.0))
                    .pb(px(148.0))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(1020.0))
                            .mx_auto()
                            .flex()
                            .flex_col()
                            .gap(px(24.0))
                            // 1. 悬浮毛玻璃顶部总控导航坞
                            .child(self.render_floating_orbital_dock(active_sec, pal, ts, cx))
                            // 2. 当前激活模块透明毛玻璃舞台
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(22.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(match active_sec {
                                        ControlSection::General => {
                                            self.render_general_module(pal, ts, cx).into_any_element()
                                        }
                                        ControlSection::Security => self
                                            .render_security_module(pal, ts, cx)
                                            .into_any_element(),
                                        ControlSection::Assistant => self
                                            .render_assistant_module(pal, ts, cx)
                                            .into_any_element(),
                                    }),
                            ),
                    ),
            )
    }

    /// 无框开放式空间页眉：左为悬浮于锦鲤水面的极简标题与遥测，右为紧凑悬浮毛玻璃三态切换胶囊
    fn render_floating_orbital_dock(
        &self,
        active_sec: ControlSection,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let settings = &self.snapshot.settings;
        let theme_lbl = match settings.theme {
            ThemePreference::ObsidianDark => "深空黑曜",
            ThemePreference::PaperLight => "极地钛白",
        };
        let secret_tbl_cnt = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| c.has_secret_columns)
            .count();
        let (sec_status_str, sec_tint) = match settings.security_posture {
            SecurityPosture::PublicAirlock => (
                format!(
                    "零真值脱敏 · {} 张涉密表 · {}",
                    secret_tbl_cnt,
                    if self.snapshot.airlock_chain_intact {
                        "SHA-256 审计链完整"
                    } else {
                        "审计链需核查"
                    }
                ),
                pal.jade_ok,
            ),
            SecurityPosture::TrustedIntranet => (
                "内网直连受控 · CIDR 白名单防护生效".to_string(),
                pal.accent,
            ),
            SecurityPosture::OfflineAirgap => (
                "纯离线物理熔断 · 零外部网络通信".to_string(),
                pal.amber_warn,
            ),
        };
        let llm_ready = settings.llm_config.provider.is_local_or_intranet()
            || self.snapshot.llm_api_key_masked.is_some();

        let (hero_title, hero_sub, active_glow) = match active_sec {
            ControlSection::General => (
                "通用与视觉",
                format!(
                    "{} · 界面 {:.0}px · 编辑器 {} {:.0}px",
                    theme_lbl,
                    settings.ui_font_size,
                    settings.editor_font_family,
                    settings.editor_font_size
                ),
                pal.accent,
            ),
            ControlSection::Security => ("涉密护栏", sec_status_str, sec_tint),
            ControlSection::Assistant => (
                "智能助手",
                format!(
                    "{} · {} · 思考{} · {}",
                    settings.llm_config.provider.label_cn(),
                    settings.llm_config.model,
                    settings.llm_config.reasoning_effort.label_cn(),
                    if llm_ready { "引擎已就绪" } else { "待配置密钥" }
                ),
                pal.pulse,
            ),
        };

        let dock_items = [
            (
                ControlSection::General,
                "通用与视觉",
                IconName::SlidersHorizontal,
                pal.accent,
                None,
            ),
            (
                ControlSection::Security,
                "涉密护栏",
                IconName::ShieldCheck,
                sec_tint,
                Some(if self.snapshot.airlock_chain_intact {
                    sec_tint
                } else {
                    pal.cinnabar_danger
                }),
            ),
            (
                ControlSection::Assistant,
                "智能助手",
                IconName::Sparkles,
                pal.pulse,
                Some(if llm_ready {
                    pal.jade_ok
                } else {
                    pal.amber_warn
                }),
            ),
        ];

        div()
            .w_full()
            .pt(px(4.0))
            .pb(px(2.0))
            .flex()
            .items_end()
            .justify_between()
            .gap(px(20.0))
            // 左侧：直接浮于锦鲤水面之上的开放式排版标题（零冗余卡片框）
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(8.0))
                                    .rounded_full()
                                    .bg(active_glow)
                                    .shadow(vec![BoxShadow {
                                        color: active_glow.opacity(0.65),
                                        offset: point(px(0.0), px(0.0)),
                                        blur_radius: px(10.0),
                                        spread_radius: px(0.0),
                                        inset: false,
                                    }]),
                            )
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.ink_primary)
                                    .child(hero_title),
                            ),
                    )
                    .child(
                        div()
                            .pl(px(18.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_features(tabular_nums())
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child(hero_sub),
                    ),
            )
            // 右侧：精致紧凑悬浮毛玻璃三态胶囊切换仪
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(40.0))
                    .p(px(3.5))
                    .rounded_full()
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(active_glow)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .children(dock_items.into_iter().enumerate().map(
                        |(idx, (sec, title, icon, tint, status_dot))| {
                            let active = active_sec == sec;
                            div()
                                .id(("orbital-dock-sec", idx))
                                .cursor_pointer()
                                .h_full()
                                .px(px(15.0))
                                .rounded_full()
                                .border_1()
                                .when(active, |d| {
                                    d.bg(tint.opacity(if pal.is_dark { 0.18 } else { 0.12 }))
                                        .border_color(tint.opacity(0.50))
                                })
                                .when(!active, |d| {
                                    d.border_color(gpui_kit::transparent_black())
                                        .hover(|s| {
                                            s.bg(pal.surface_hover.opacity(0.55))
                                                .text_color(pal.ink_primary)
                                        })
                                })
                                .flex()
                                .items_center()
                                .gap(px(6.5))
                                .text_size(ts.caption)
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active {
                                    pal.ink_primary
                                } else {
                                    pal.ink_muted
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.control_section = sec;
                                    this.font_picker_open = false;
                                    if sec == ControlSection::Security {
                                        this.refresh_asset_radar(cx);
                                    }
                                    cx.notify();
                                }))
                                .child(vec_icon(
                                    icon,
                                    13.5,
                                    if active { tint } else { pal.ink_muted },
                                ))
                                .child(title)
                                .when_some(status_dot, |d, dot| {
                                    d.child(div().size(px(4.5)).rounded_full().bg(dot))
                                })
                        },
                    )),
            )
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // 模块一：通用与视觉（双主题实景玻璃舱 · 阅读排版 · 锦鲤动效 · SQL 编辑器工坊）
    // ═══════════════════════════════════════════════════════════════════════════
    fn render_general_module(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let settings = self.snapshot.settings.clone();
        let cur_theme = settings.theme;
        let cur_view = settings.folio_view_mode;
        let pond_on = settings.ambient_pond_enabled;
        let ui_sz = settings.ui_font_size;
        let chat_sz = settings.chat_font_size;
        let ed_sz = settings.editor_font_size;
        let ed_font_resolved = resolve_editor_font_family(&settings.editor_font_family);
        let ed_font_display = settings.editor_font_family.clone();

        let all_fonts = local_font_families();
        let font_query = self
            .font_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let filtered_fonts: Vec<String> = if self.font_picker_open {
            all_fonts
                .iter()
                .filter(|f| font_query.is_empty() || f.to_ascii_lowercase().contains(&font_query))
                .take(48)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // ── 玻璃舱 1：空间视觉与主题 ─────────────────────────────────────────
            .child(
                Self::glass_pane(Some(pal.accent), pal)
                    // 舱眉 + 双主题实景微缩模型
                    .child(
                        div()
                            .p(px(24.0))
                            .flex()
                            .flex_col()
                            .gap(px(16.0))
                            .child(Self::pane_header(
                                "空间视觉与沉浸动效",
                                "切换全工作台光谱主题、阅读密度与活体锦鲤环境层",
                                pal.accent,
                                pal,
                                ts,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .gap(px(16.0))
                                    .child(self.render_theme_preview_card(
                                        "pref-theme-dark",
                                        ThemePreference::ObsidianDark,
                                        "深空黑曜",
                                        "深邃暗调 · 透明光效与夜间高专注",
                                        cur_theme == ThemePreference::ObsidianDark,
                                        pal,
                                        ts,
                                        cx,
                                    ))
                                    .child(self.render_theme_preview_card(
                                        "pref-theme-light",
                                        ThemePreference::PaperLight,
                                        "极地钛白",
                                        "冰晶冷白 · 日间高通透与墨韵感",
                                        cur_theme == ThemePreference::PaperLight,
                                        pal,
                                        ts,
                                        cx,
                                    )),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    // 界面字号
                    .child(
                        div()
                            .px(px(24.0))
                            .py(px(18.0))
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
                                                    .child("全局界面字号"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child("平滑缩放数据表单元格、标题栏与所有悬浮舱排版比例"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.0))
                                            .when((ui_sz - 13.0).abs() > 0.1, |d| {
                                                d.child(
                                                    div()
                                                        .id("reset-ui-font-sz")
                                                        .cursor_pointer()
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_muted)
                                                        .hover(|s| s.text_color(pal.accent))
                                                        .on_click(cx.listener(|this, _, win, cx| {
                                                            this.ui_font_slider.update(
                                                                cx,
                                                                |s, cx| s.set_value(13.0, win, cx),
                                                            );
                                                            this.apply_action(
                                                                WorkbenchAction::SetUiFontSize(
                                                                    13.0,
                                                                ),
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        }))
                                                        .child("恢复 13.0px"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .px(px(9.5))
                                                    .py(px(3.0))
                                                    .rounded_full()
                                                    .bg(pal.accent_soft)
                                                    .border_1()
                                                    .border_color(pal.accent_border)
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent)
                                                    .child(format!("{:.1} px", ui_sz)),
                                            ),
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
                                            .child("11"),
                                    )
                                    .child(div().flex_1().child(Slider::new(&self.ui_font_slider)))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("17"),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    // 沉浸对话与 Markdown 独立字号
                    .child(
                        div()
                            .px(px(24.0))
                            .py(px(18.0))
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
                                                    .child("对话与 Markdown 正文字号"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child("独立调控沉浸星轨对话与悬浮答复中的 Markdown 标题、正文与表格字号"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.0))
                                            .when((chat_sz - 14.5).abs() > 0.1, |d| {
                                                d.child(
                                                    div()
                                                        .id("reset-chat-font-sz")
                                                        .cursor_pointer()
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_muted)
                                                        .hover(|s| s.text_color(pal.pulse))
                                                        .on_click(cx.listener(|this, _, win, cx| {
                                                            this.chat_font_slider.update(
                                                                cx,
                                                                |s, cx| s.set_value(14.5, win, cx),
                                                            );
                                                            this.apply_action(
                                                                WorkbenchAction::SetChatFontSize(
                                                                    14.5,
                                                                ),
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        }))
                                                        .child("恢复 14.5px"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .px(px(9.5))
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
                                                    .child(format!("{:.1} px", chat_sz)),
                                            ),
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
                                            .child("12"),
                                    )
                                    .child(div().flex_1().child(Slider::new(&self.chat_font_slider)))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("20"),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    // 默认库表展厅视图 + 动态锦鲤池塘双行
                    .child(
                        div()
                            .px(px(24.0))
                            .py(px(16.0))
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
                                            .child("库表展厅默认形态"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child("百表规模下三态均以 120 FPS 虚拟滚动秒切"),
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
                                    .children(
                                        [
                                            (FolioViewMode::CompactIndex, IconName::List, "名录"),
                                            (FolioViewMode::SampleStrip, IconName::Rows3, "样本"),
                                            (
                                                FolioViewMode::MatrixCard,
                                                IconName::LayoutGrid,
                                                "卡片",
                                            ),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (vm, icon, lbl))| {
                                            let active = cur_view == vm;
                                            div()
                                                .id(("pref-view-opt", i))
                                                .cursor_pointer()
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded_full()
                                                .when(active, |d| {
                                                    d.bg(pal.accent_soft)
                                                        .border_1()
                                                        .border_color(pal.accent_border)
                                                        .text_color(pal.accent)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                })
                                                .when(!active, |d| {
                                                    d.border_1()
                                                        .border_color(gpui_kit::transparent_black())
                                                        .text_color(pal.ink_muted)
                                                        .hover(|s| s.text_color(pal.ink_primary))
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(ts.micro)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::SetFolioViewMode(vm),
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    icon,
                                                    12.0,
                                                    if active { pal.accent } else { pal.ink_muted },
                                                ))
                                                .child(lbl)
                                        }),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(
                        div()
                            .id("pref-toggle-pond")
                            .cursor_pointer()
                            .px(px(24.0))
                            .py(px(16.0))
                            .hover(|s| s.bg(pal.surface_hover.opacity(0.45)))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.0))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SetAmbientPondEnabled(!pond_on),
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
                                            .child("活体动态 ASCII 锦鲤池塘"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child("在库表展厅、星轨待命台与设置中心全屏流淌，点击水面留白可投喂激起涟漪"),
                                    ),
                            )
                            .child(Self::render_micro_switch(pond_on, pal.accent, pal)),
                    ),
            )
            // ── 玻璃舱 2：SQL 代码工坊排版 ───────────────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(
                        div()
                            .p(px(24.0))
                            .flex()
                            .flex_col()
                            .gap(px(16.0))
                            .child(Self::pane_header(
                                "SQL 编辑器排版工坊",
                                "定制代码等宽字体与阅读字号，实时预览中文与关键字混排质感",
                                pal.pulse,
                                pal,
                                ts,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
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
                                                    .child("代码字体"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "默认内置 Cascadia Mono · 已索引 {} 款本机字体",
                                                        all_fonts.len()
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("open-font-picker-btn")
                                            .cursor_pointer()
                                            .px(px(14.0))
                                            .py(px(7.0))
                                            .rounded(px(9.5))
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(if self.font_picker_open {
                                                pal.accent
                                            } else {
                                                pal.glass_border
                                            })
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.font_picker_open = !this.font_picker_open;
                                                if this.font_picker_open {
                                                    this.font_search_input
                                                        .update(cx, |s, cx| s.focus(win, cx));
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .font_family(ed_font_resolved.clone())
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(ed_font_display.clone()),
                                            )
                                            .child(vec_icon(
                                                if self.font_picker_open {
                                                    IconName::ChevronUp
                                                } else {
                                                    IconName::ChevronDown
                                                },
                                                12.5,
                                                pal.ink_muted,
                                            )),
                                    ),
                            )
                            .when(self.font_picker_open, |el| {
                                let active_name = ed_font_display.clone();
                                let filtered_n = filtered_fonts.len();
                                el.child(
                                    div()
                                        .w_full()
                                        .p(px(12.0))
                                        .rounded(px(12.0))
                                        .bg(pal.glass_panel_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .flex()
                                        .flex_col()
                                        .gap(px(9.0))
                                        .child(render_precision_search_box(
                                            "font-search",
                                            &self.font_search_input,
                                            pal.accent,
                                            if font_query.is_empty() {
                                                None
                                            } else {
                                                Some(format!("{}", filtered_n))
                                            },
                                            pal,
                                            ts,
                                            cx,
                                        ))
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(208.0))
                                                .overflow_y_scrollbar()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .children(filtered_fonts.into_iter().enumerate().map(
                                                    |(fi, fname)| {
                                                        let is_sel = fname == active_name;
                                                        let pick_name = fname.clone();
                                                        let is_builtin = fname == "Cascadia Mono";
                                                        div()
                                                            .id(("local-font-opt", fi))
                                                            .cursor_pointer()
                                                            .px(px(11.0))
                                                            .py(px(7.0))
                                                            .rounded(px(8.0))
                                                            .when(is_sel, |d| d.bg(pal.accent_soft))
                                                            .when(!is_sel, |d| {
                                                                d.hover(|s| s.bg(pal.surface_hover))
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.font_picker_open = false;
                                                                    this.apply_action(
                                                                        WorkbenchAction::SetEditorFontFamily(
                                                                            pick_name.clone(),
                                                                        ),
                                                                        "用户",
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(8.0))
                                                                    .child(
                                                                        div()
                                                                            .font_family(
                                                                                SharedString::from(
                                                                                    fname.clone(),
                                                                                ),
                                                                            )
                                                                            .text_size(ts.body)
                                                                            .text_color(if is_sel {
                                                                                pal.accent
                                                                            } else {
                                                                                pal.ink_primary
                                                                            })
                                                                            .child(fname),
                                                                    )
                                                                    .when(is_builtin, |d| {
                                                                        d.child(
                                                                            div()
                                                                                .px(px(5.5))
                                                                                .py(px(1.0))
                                                                                .rounded_full()
                                                                                .bg(pal.accent_soft)
                                                                                .text_size(px(9.5))
                                                                                .text_color(pal.accent)
                                                                                .child("内置"),
                                                                        )
                                                                    }),
                                                            )
                                                            .when(is_sel, |d| {
                                                                d.child(vec_icon(
                                                                    IconName::Check,
                                                                    13.0,
                                                                    pal.accent,
                                                                ))
                                                            })
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(
                        div()
                            .px(px(24.0))
                            .py(px(18.0))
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
                                            .text_size(ts.body)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child("编辑器字号"),
                                    )
                                    .child(
                                        div()
                                            .px(px(9.5))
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
                                            .child(format!("{:.1} px", ed_sz)),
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
                                            .child("11"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .child(Slider::new(&self.editor_font_slider)),
                                    )
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("22"),
                                    ),
                            )
                            // 实景语法高亮代码透视条
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .w_full()
                                    .px(px(18.0))
                                    .py(px(14.0))
                                    .rounded(px(11.0))
                                    .bg(pal.glass_panel_soft)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .font_family(ed_font_resolved)
                                    .text_size(px(ed_sz))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.pulse)
                                            .child("SELECT"),
                                    )
                                    .child(div().text_color(pal.ink_primary).child("所属街道,"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent)
                                            .child("SUM"),
                                    )
                                    .child(div().text_color(pal.ink_primary).child("(实发金额)"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.pulse)
                                            .child("FROM"),
                                    )
                                    .child(div().text_color(pal.jade_ok).child("民生补贴明细"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.pulse)
                                            .child("GROUP BY"),
                                    )
                                    .child(div().text_color(pal.amber_warn).child("1;")),
                            ),
                    ),
            )
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // 模块二：涉密护栏治理中心 v2（全透明科幻玻璃台 · 唯一入口在设置中心）
    // ═══════════════════════════════════════════════════════════════════════════
    fn render_security_module(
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
            .asset_radar_items
            .iter()
            .filter(|it| it.sensitivity == SensitivityLevel::Secret)
            .count();
        let term_count = self.snapshot.settings.custom_secret_terms.len();
        let audit_count = self.snapshot.airlock_audit_logs.len();
        let chain_ok = self.snapshot.airlock_chain_intact;
        let keychain_lbl = self.snapshot.keychain_backend.clone();
        let active_sub = self.security_subtab;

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
                                        this.security_subtab = tab;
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
                            .child(Input::new(&self.intranet_cidr_input).appearance(false)),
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
                                let raw = this.intranet_cidr_input.read(cx).value().trim().to_string();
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
                                this.intranet_cidr_input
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
        let query = self.asset_radar_search_input.read(cx).value().trim().to_string();
        let mut secret_n = 0usize;
        let mut sens_n = 0usize;
        let mut pub_n = 0usize;
        for it in &self.asset_radar_items {
            match it.sensitivity {
                SensitivityLevel::Secret => secret_n += 1,
                SensitivityLevel::Sensitive => sens_n += 1,
                SensitivityLevel::Public => pub_n += 1,
            }
        }
        let total_cols = self.asset_radar_items.len();

        let filtered: Vec<_> = self
            .asset_radar_items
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
                                    &self.asset_radar_search_input,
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
                            .child(if self.asset_radar_items.is_empty() {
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
        let sample_text = self.airlock_sim_input.read(cx).value().to_string();
        let mut entities = self.airlock_sim_entities.clone();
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
        let custom_terms = &self.snapshot.settings.custom_secret_terms;
        let (report, roundtrip_ok) = simulate_airlock_mask(
            &sample_text,
            SecurityPosture::PublicAirlock,
            &entities,
            custom_terms,
        );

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
                                                                    this.airlock_sim_input.update(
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
                                                    this.airlock_sim_input.update(cx, |st, cx| {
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
                                .child(Textarea::new(&self.airlock_sim_input).appearance(false)),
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
            .selected_audit_log_id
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
                                    this.selected_audit_log_id = None;
                                    this.session_airlock_diffs.clear();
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
                                        this.selected_audit_log_id = Some(rid);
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
                                    .session_airlock_diffs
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

    // ═══════════════════════════════════════════════════════════════════════════
    // 模块三：智能助手（悬浮毛玻璃推理舱 · 能力工坊 · 业务口径记忆 · 个人 /口令）
    // ═══════════════════════════════════════════════════════════════════════════
    fn render_assistant_module(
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
                            .child(div().flex_1().child(Slider::new(&self.llm_temp_slider)))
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
                                    .child(Input::new(&self.llm_custom_prompt_input).appearance(false)),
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
                                            .llm_custom_prompt_input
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
        let testing = self.llm_testing;
        let test_status = self.llm_test_status.clone();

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
                                            Input::new(&self.llm_custom_name_input)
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
                                    .child(Input::new(&self.llm_base_url_input).appearance(false)),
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
                                    .child(Input::new(&self.llm_model_input).appearance(false)),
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
                                    .child(Input::new(&self.llm_api_key_input).appearance(false)),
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
                                        if !this.llm_testing {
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
                    .when_some(self.llm_probe_report.clone(), |el, rep| {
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

    fn render_custom_secret_terms_block(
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
                            .child(Input::new(&self.secret_term_input).appearance(false)),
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
                                let term = this.secret_term_input.read(cx).value().trim().to_string();
                                if !term.is_empty() {
                                    this.apply_action(
                                        WorkbenchAction::AddCustomSecretTerm { term },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.secret_term_input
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

    fn render_vault_password_block(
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
                            .child(Input::new(&self.vault_label_input).appearance(false)),
                    )
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.vault_password_input).appearance(false)),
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
                                let label = this.vault_label_input.read(cx).value().to_string();
                                let pwd = this.vault_password_input.read(cx).value().to_string();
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
                                this.vault_label_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                this.vault_password_input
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
                                    .child(Input::new(&self.memory_title_input).appearance(false)),
                            )
                            .child(
                                Self::glass_field(pal)
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.memory_content_input).appearance(false)),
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
                                            this.memory_title_input.read(cx).value().to_string();
                                        let content =
                                            this.memory_content_input.read(cx).value().to_string();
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
                                        this.memory_title_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        this.memory_content_input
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
                            .child(Input::new(&self.skill_trigger_input).appearance(false)),
                    )
                    .child(
                        Self::glass_field(pal)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.skill_prompt_input).appearance(false)),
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
                                let trig = this.skill_trigger_input.read(cx).value().to_string();
                                let tmpl = this.skill_prompt_input.read(cx).value().to_string();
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
                                this.skill_trigger_input
                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                this.skill_prompt_input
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
                        div()
                            .id(("skill-pill", sid as usize))
                            .px(px(10.5))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(pal.pulse_soft)
                            .border_1()
                            .border_color(pal.pulse_border)
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.pulse)
                                    .child(sk.trigger),
                            )
                            .child(
                                div()
                                    .max_w(px(210.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_secondary)
                                    .child(sk.prompt_template),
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

    // ── 科幻悬浮透明毛玻璃视觉原语 ─────────────────────────────────────────────

    /// 核心悬浮毛玻璃容器（透见活体锦鲤 + 可选顶部 1.5px 光谱高光丝 + 深空景深光晕）
    fn glass_pane(top_rim: Option<Hsla>, pal: InkPalette) -> Div {
        div()
            .w_full()
            .relative()
            .rounded(px(16.0))
            .bg(pal.glass_panel)
            .border_1()
            .border_color(pal.glass_border)
            .shadow(pal.glass_panel_shadow(top_rim))
            .overflow_hidden()
            .flex()
            .flex_col()
            .when_some(top_rim, |d, rim| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(28.0))
                        .right(px(28.0))
                        .h(px(1.5))
                        .rounded_full()
                        .bg(rim.opacity(0.65)),
                )
            })
    }

    /// 统一毛玻璃输入槽
    fn glass_field(pal: InkPalette) -> Div {
        div()
            .h(px(34.0))
            .px(px(11.5))
            .rounded(px(9.5))
            .bg(pal.glass_pill)
            .border_1()
            .border_color(pal.glass_border)
            .flex()
            .items_center()
            .text_color(pal.ink_primary)
    }

    fn pane_header(
        title: &'static str,
        subtitle: &'static str,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.5))
                    .child(div().size(px(6.0)).rounded_full().bg(tint))
                    .child(
                        div()
                            .text_size(ts.title_md)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .pl(px(13.5))
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(subtitle),
            )
    }

    fn telemetry_stat_cell(
        label: &'static str,
        value: String,
        sub: &'static str,
        tint: Hsla,
        right_border: bool,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .px(px(22.0))
            .py(px(16.0))
            .when(right_border, |d| d.border_r_1().border_color(pal.hairline))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.5))
                    .child(div().size(px(6.0)).rounded_full().bg(tint))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .child(label),
                    ),
            )
            .child(
                div()
                    .font_features(tabular_nums())
                    .text_size(ts.title_md)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(value),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(pal.ink_faint)
                    .child(sub),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_theme_preview_card(
        &self,
        id: &'static str,
        target: ThemePreference,
        title: &'static str,
        subtitle: &'static str,
        active: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = InkPalette::for_theme(target);
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .p(px(14.0))
            .rounded(px(13.0))
            .bg(if active {
                pal.accent.opacity(if pal.is_dark { 0.14 } else { 0.09 })
            } else {
                pal.glass_panel_soft
            })
            .border_1()
            .border_color(if active {
                pal.accent.opacity(0.65)
            } else {
                pal.glass_border
            })
            .hover(|s| s.border_color(pal.accent_border))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .on_click(cx.listener(move |this, _, win, cx| {
                this.apply_action(WorkbenchAction::SetTheme(target), "用户", win, cx);
            }))
            .child(
                div()
                    .w_full()
                    .h(px(82.0))
                    .rounded(px(9.5))
                    .bg(preview.canvas)
                    .border_1()
                    .border_color(preview.border_strong)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(18.0))
                            .w_full()
                            .px(px(9.0))
                            .bg(preview.surface)
                            .border_b_1()
                            .border_color(preview.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(div().size(px(5.0)).rounded_full().bg(preview.cinnabar_danger.opacity(0.75)))
                                    .child(div().size(px(5.0)).rounded_full().bg(preview.amber_warn.opacity(0.75)))
                                    .child(div().size(px(5.0)).rounded_full().bg(preview.jade_ok.opacity(0.75))),
                            )
                            .child(
                                div()
                                    .w(px(22.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(preview.accent),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p(px(8.0))
                            .flex()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .flex_1()
                                    .rounded(px(6.0))
                                    .bg(preview.surface)
                                    .border_1()
                                    .border_color(preview.border)
                                    .p(px(6.5))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.5))
                                    .child(
                                        div()
                                            .w(relative(0.65))
                                            .h(px(3.5))
                                            .rounded_full()
                                            .bg(preview.ink_primary),
                                    )
                                    .child(
                                        div()
                                            .w(relative(0.88))
                                            .h(px(2.5))
                                            .rounded_full()
                                            .bg(preview.ink_faint),
                                    )
                                    .child(
                                        div()
                                            .w(relative(0.52))
                                            .h(px(2.5))
                                            .rounded_full()
                                            .bg(preview.ink_faint),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .rounded(px(6.0))
                                    .bg(preview.surface)
                                    .border_1()
                                    .border_color(preview.accent_border)
                                    .p(px(6.5))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.5))
                                    .child(
                                        div()
                                            .w(relative(0.55))
                                            .h(px(3.5))
                                            .rounded_full()
                                            .bg(preview.accent),
                                    )
                                    .child(
                                        div()
                                            .w(relative(0.78))
                                            .h(px(2.5))
                                            .rounded_full()
                                            .bg(preview.ink_muted),
                                    )
                                    .child(
                                        div()
                                            .w(relative(0.60))
                                            .h(px(2.5))
                                            .rounded_full()
                                            .bg(preview.jade_ok.opacity(0.65)),
                                    ),
                            ),
                    ),
            )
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
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(subtitle),
                            ),
                    )
                    .when(active, |d| {
                        d.child(vec_icon(IconName::CircleCheck, 17.0, pal.accent))
                    }),
            )
    }
}
