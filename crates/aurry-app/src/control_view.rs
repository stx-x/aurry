use aurry_proto::{
    FolioViewMode, SecurityPosture, SpatialStage, ThemePreference, UiDensity, WorkbenchAction,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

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
                                this.control.font_picker_open = false;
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
                                this.control.font_picker_open = false;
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
        let active_sec = self.control.control_section;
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
                                        ControlSection::Limits => self
                                            .render_limits_module(pal, ts, cx)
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
        let llm_ready = settings.llm_config.is_active_local_or_intranet()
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
                    settings.llm_config.active_display_name(),
                    settings.llm_config.model,
                    settings.llm_config.reasoning_effort.label_cn(),
                    if llm_ready { "引擎已就绪" } else { "待配置密钥" }
                ),
                pal.pulse,
            ),
            ControlSection::Limits => (
                "运行限额",
                format!(
                    "目录深度 {} · JS内存 {} · 读取超时 {} · 分组下限 {}",
                    if settings.runtime_limits.import_max_folder_depth == 0 {
                        "不限".to_string()
                    } else {
                        format!("{}层", settings.runtime_limits.import_max_folder_depth)
                    },
                    if settings.runtime_limits.js_memory_limit_mb == 0 {
                        "不限".to_string()
                    } else {
                        format!("{}MB", settings.runtime_limits.js_memory_limit_mb)
                    },
                    if settings.runtime_limits.llm_read_timeout_secs == 0 {
                        "不限".to_string()
                    } else {
                        format!("{}秒", settings.runtime_limits.llm_read_timeout_secs)
                    },
                    if settings.airlock_k_floor <= 1 {
                        "关闭".to_string()
                    } else {
                        format!("k≥{}", settings.airlock_k_floor)
                    },
                ),
                pal.amber_warn,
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
            (
                ControlSection::Limits,
                "运行限额",
                IconName::Cpu,
                pal.amber_warn,
                None,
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
                                    this.control.control_section = sec;
                                    this.control.font_picker_open = false;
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
        let reduced_motion = settings.reduced_motion;
        let cur_density = settings.ui_density;
        let ui_sz = settings.ui_font_size;
        let chat_sz = settings.chat_font_size;
        let ed_sz = settings.editor_font_size;
        let ed_font_resolved = resolve_editor_font_family(&settings.editor_font_family);
        let ed_font_display = settings.editor_font_family.clone();

        let all_fonts = local_font_families();
        let font_query = self
            .control.font_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let filtered_fonts: Vec<String> = if self.control.font_picker_open {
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
                                                            this.control.ui_font_slider.update(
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
                                    .child(div().flex_1().child(Slider::new(&self.control.ui_font_slider)))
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
                                                            this.control.chat_font_slider.update(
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
                                    .child(div().flex_1().child(Slider::new(&self.control.chat_font_slider)))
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
                    )
                    .child(crate::ds::ui::hairline_divider(pal))
                    .child(
                        div()
                            .id("pref-toggle-reduced-motion")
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
                                    WorkbenchAction::SetReducedMotion(!reduced_motion),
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
                                            .child("减弱动态效果"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child("暂停背景池塘帧循环与浮层/首行弹性过渡，适合长时间专注分析或远程桌面"),
                                    ),
                            )
                            .child(Self::render_micro_switch(reduced_motion, pal.accent, pal)),
                    )
                    .child(crate::ds::ui::hairline_divider(pal))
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
                                    .child(div().text_size(ts.body).font_weight(FontWeight::MEDIUM).text_color(pal.ink_primary).child("表格与界面信息密度"))
                                    .child(div().text_size(ts.micro).text_color(pal.ink_muted).child(cur_density.subtitle())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .children([UiDensity::Compact, UiDensity::Comfortable].into_iter().map(|d| {
                                        let active = cur_density == d;
                                        div()
                                            .id(SharedString::from(format!("pref-density-{:?}", d)))
                                            .cursor_pointer()
                                            .px(px(12.0))
                                            .py(px(5.0))
                                            .rounded_full()
                                            .bg(if active { pal.accent_soft } else { pal.glass_pill })
                                            .border_1()
                                            .border_color(if active { pal.accent_border } else { pal.glass_border })
                                            .text_size(ts.micro)
                                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                            .text_color(if active { pal.accent } else { pal.ink_secondary })
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.apply_action(WorkbenchAction::SetUiDensity(d), "用户", win, cx);
                                            }))
                                            .child(d.label())
                                    })),
                            ),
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
                                            .border_color(if self.control.font_picker_open {
                                                pal.accent
                                            } else {
                                                pal.glass_border
                                            })
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.control.font_picker_open = !this.control.font_picker_open;
                                                if this.control.font_picker_open {
                                                    this.control.font_search_input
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
                                                if self.control.font_picker_open {
                                                    IconName::ChevronUp
                                                } else {
                                                    IconName::ChevronDown
                                                },
                                                12.5,
                                                pal.ink_muted,
                                            )),
                                    ),
                            )
                            .when(self.control.font_picker_open, |el| {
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
                                            &self.control.font_search_input,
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
                                                                    this.control.font_picker_open = false;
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
                                            .child(Slider::new(&self.control.editor_font_slider)),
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


    // ── 科幻悬浮透明毛玻璃视觉原语 ─────────────────────────────────────────────

    /// 核心悬浮毛玻璃容器（透见活体锦鲤 + 可选顶部 1.5px 光谱高光丝 + 深空景深光晕）
    pub(crate) fn glass_pane(top_rim: Option<Hsla>, pal: InkPalette) -> Div {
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
    pub(crate) fn glass_field(pal: InkPalette) -> Div {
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

    pub(crate) fn pane_header(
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

    pub(crate) fn telemetry_stat_cell(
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
