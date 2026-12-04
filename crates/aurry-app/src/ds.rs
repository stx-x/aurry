//! 设计系统令牌（Design Tokens）、通用视图原语与自动化守门测试。
//!
//! - 颜色：一律来自 [`crate::palette::InkPalette`] 的语义角色（`pal.grid()`、`pal.scan()`、`pal.scrim()` …），
//!   视图文件中禁止出现 `rgb(0x..)` / `rgba(0x..)` 字面量（由下方测试强制）。
//! - 间距 / 圆角 / 动效：统一使用本模块的阶梯常量，动效时长通过 [`motion::scaled_duration`] 响应「减弱动态效果」设置。
//! - 体量：视图文件与核心热文件均设置行数上限（棘轮：只允许调低，不允许调高）；新功能应拆到独立模块。

#![allow(dead_code)]

use std::time::Duration;

/// 4pt 间距阶梯
pub(crate) mod space {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const S: f32 = 6.0;
    pub const M: f32 = 8.0;
    pub const L: f32 = 12.0;
    pub const XL: f32 = 16.0;
    pub const XXL: f32 = 24.0;
    pub const XXXL: f32 = 32.0;
}

/// 圆角阶梯：控件 / 卡片 / 浮层 / 大浮层
pub(crate) mod radius {
    pub const CONTROL: f32 = 6.0;
    pub const CARD: f32 = 10.0;
    pub const PANEL: f32 = 14.0;
    pub const SHEET: f32 = 20.0;
}

/// 动效时长阶梯：微交互 / 常规过渡 / 空间转场（单次过渡不超过 320ms）
pub(crate) mod motion {
    use super::*;

    pub const FAST: Duration = Duration::from_millis(120);
    pub const BASE: Duration = Duration::from_millis(200);
    pub const SLOW: Duration = Duration::from_millis(320);

    /// 响应「减弱动态效果」偏好：开启时压缩为 1ms（避免 GPUI 动画除零，同时实现瞬时落位）
    pub fn scaled_duration(base: Duration, reduced_motion: bool) -> Duration {
        if reduced_motion {
            Duration::from_millis(1)
        } else {
            base
        }
    }

    /// 标准减速曲线（cubic ease-out）
    pub fn ease_out(t: f32) -> f32 {
        let u = 1.0 - t.clamp(0.0, 1.0);
        1.0 - u * u * u
    }

    /// 轻微回弹（浮层弹出），超调约 3%
    pub fn ease_out_back(t: f32) -> f32 {
        let c1: f32 = 1.15;
        let c3: f32 = c1 + 1.0;
        let u = t.clamp(0.0, 1.0) - 1.0;
        1.0 + c3 * u * u * u + c1 * u * u
    }
}

/// 控件高度阶梯
pub(crate) mod size {
    pub const ICON_BUTTON: f32 = 22.0;
    pub const PILL: f32 = 28.0;
    pub const INPUT: f32 = 32.0;
    pub const COMMAND_BAR: f32 = 56.0;
}

/// 通用视觉原语（统一复用，减少各视图手写重复布局）
pub(crate) mod ui {
    use gpui_kit::assets::IconName;
    use gpui_kit::*;

    use super::{radius, space};
    use crate::palette::{InkPalette, TypeScale};
    use crate::ui_kit::vec_icon;

    /// 1px 语义分割线
    pub fn hairline_divider(pal: InkPalette) -> Div {
        div().h(px(1.0)).w_full().bg(pal.hairline)
    }

    /// 语义状态胶囊（统一字号、内边距与 1px 描边）
    pub fn pill_badge(
        label: impl Into<SharedString>,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .px(px(space::M))
            .py(px(space::XXS))
            .rounded_full()
            .bg(tint.opacity(if pal.is_dark { 0.16 } else { 0.10 }))
            .border_1()
            .border_color(tint.opacity(0.32))
            .text_size(ts.micro)
            .font_weight(FontWeight::MEDIUM)
            .text_color(tint)
            .child(label.into())
    }

    /// 轻量空态占位卡片
    pub fn empty_state_card(
        icon: IconName,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .w_full()
            .px(px(space::XXL))
            .py(px(space::XXL))
            .rounded(px(radius::CARD))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(space::S))
            .child(vec_icon(icon, 20.0, pal.ink_muted))
            .child(
                div()
                    .text_size(ts.body)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.ink_primary)
                    .child(title.into()),
            )
            .child(
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(subtitle.into()),
            )
    }
}

#[cfg(test)]
mod guard {
    /// 全部视图与交互源文件（不含 palette.rs 与本文件）
    const VIEW_SOURCES: &[(&str, &str)] = &[
        ("agent_cards.rs", include_str!("agent_cards.rs")),
        ("agent_inspector.rs", include_str!("agent_inspector.rs")),
        ("agent_markdown.rs", include_str!("agent_markdown.rs")),
        ("agent_popovers.rs", include_str!("agent_popovers.rs")),
        ("agent_view.rs", include_str!("agent_view.rs")),
        ("airlock_diff_view.rs", include_str!("airlock_diff_view.rs")),
        ("ascii_pond.rs", include_str!("ascii_pond.rs")),
        ("chamber_workbench.rs", include_str!("chamber_workbench.rs")),
        ("command_palette.rs", include_str!("command_palette.rs")),
        ("control_assistant.rs", include_str!("control_assistant.rs")),
        ("control_security.rs", include_str!("control_security.rs")),
        ("control_view.rs", include_str!("control_view.rs")),
        ("export_studio_tabs.rs", include_str!("export_studio_tabs.rs")),
        ("export_view.rs", include_str!("export_view.rs")),
        ("folio_inspector.rs", include_str!("folio_inspector.rs")),
        ("folio_view.rs", include_str!("folio_view.rs")),
        ("import_studio_tabs.rs", include_str!("import_studio_tabs.rs")),
        ("import_view.rs", include_str!("import_view.rs")),
        ("omni_dock.rs", include_str!("omni_dock.rs")),
        ("sheet_cell_actions.rs", include_str!("sheet_cell_actions.rs")),
        ("sheet_chamber.rs", include_str!("sheet_chamber.rs")),
        ("sheet_overlays.rs", include_str!("sheet_overlays.rs")),
        ("sheet_profile.rs", include_str!("sheet_profile.rs")),
        ("sheet_spotlight.rs", include_str!("sheet_spotlight.rs")),
        ("sheet_view.rs", include_str!("sheet_view.rs")),
        ("table_diff_modal.rs", include_str!("table_diff_modal.rs")),
        ("ui_kit.rs", include_str!("ui_kit.rs")),
        ("workspace.rs", include_str!("workspace.rs")),
        ("workspace_agent.rs", include_str!("workspace_agent.rs")),
        ("workspace_agent_sessions.rs", include_str!("workspace_agent_sessions.rs")),
        ("workspace_editor.rs", include_str!("workspace_editor.rs")),
        ("workspace_io.rs", include_str!("workspace_io.rs")),
        ("workspace_io_studio.rs", include_str!("workspace_io_studio.rs")),
        ("workspace_llm.rs", include_str!("workspace_llm.rs")),
        ("workspace_state.rs", include_str!("workspace_state.rs")),
    ];

    /// 视图文件行数上限（棘轮：只允许调低，不允许调高）
    const MAX_LINES: &[(&str, usize)] = &[
        ("workspace.rs", 2_950),
        ("sheet_view.rs", 2_750),
        ("control_assistant.rs", 2_250),
        ("workspace_agent.rs", 2_000),
        ("agent_view.rs", 1_950),
        ("control_security.rs", 1_800),
        ("control_view.rs", 1_650),
        ("sheet_chamber.rs", 920),
        ("agent_popovers.rs", 800),
        ("workspace_io.rs", 750),
        ("agent_cards.rs", 680),
        ("workspace_llm.rs", 650),
        ("sheet_overlays.rs", 540),
        ("airlock_diff_view.rs", 520),
        ("workspace_editor.rs", 500),
        ("agent_markdown.rs", 480),
        ("workspace_agent_sessions.rs", 320),
        ("workspace_state.rs", 260),
    ];

    /// 底层核心热文件行数上限（防止已拆分的存储/模型核心重新膨胀）
    const CORE_HOT_FILE_LIMITS: &[(&str, &str, usize)] = &[
        (
            "aurry-storage/src/duck_store.rs",
            include_str!("../../aurry-storage/src/duck_store.rs"),
            3_600,
        ),
        (
            "aurry-agent/src/llm.rs",
            include_str!("../../aurry-agent/src/llm.rs"),
            1_200,
        ),
    ];

    #[test]
    fn view_layer_has_no_inline_color_literals() {
        let mut offenders = Vec::new();
        for (name, src) in VIEW_SOURCES {
            for (i, line) in src.lines().enumerate() {
                if line.contains("rgba(0x") || line.contains("rgb(0x") {
                    offenders.push(format!("{}:{}  {}", name, i + 1, line.trim()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "视图层禁止内联颜色字面量，请在 palette.rs 中定义语义色后引用：\n{}",
            offenders.join("\n")
        );
    }

    #[test]
    fn view_files_stay_within_line_budget() {
        let mut over = Vec::new();
        for (name, limit) in MAX_LINES {
            let src = VIEW_SOURCES
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, s)| *s)
                .unwrap_or_default();
            let lines = src.lines().count();
            if lines > *limit {
                over.push(format!("{name}: {lines} 行 > 上限 {limit}"));
            }
        }
        assert!(
            over.is_empty(),
            "视图文件超出体量上限，请把新功能拆到独立模块：\n{}",
            over.join("\n")
        );
    }

    #[test]
    fn core_hot_files_stay_within_line_budget() {
        let mut over = Vec::new();
        for (name, src, limit) in CORE_HOT_FILE_LIMITS {
            let lines = src.lines().count();
            if lines > *limit {
                over.push(format!("{name}: {lines} 行 > 上限 {limit}"));
            }
        }
        assert!(
            over.is_empty(),
            "核心热文件超出体量上限，请保持模块化拆分：\n{}",
            over.join("\n")
        );
    }

    #[test]
    fn motion_curves_and_reduced_motion_are_well_formed() {
        use super::motion::*;
        assert!((ease_out(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-6);
        let peak = (0..=100)
            .map(|i| ease_out_back(i as f32 / 100.0))
            .fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.06, "回弹超调应控制在 6% 以内: {peak}");
        assert_eq!(scaled_duration(BASE, false), BASE);
        assert_eq!(scaled_duration(SLOW, true), super::Duration::from_millis(1));
    }

    #[test]
    fn workspace_top_level_field_budget_prevents_god_object_regression() {
        let src = include_str!("workspace.rs");
        let start = src
            .find("pub struct AurryWorkspace {")
            .expect("AurryWorkspace struct must exist");
        let body = &src[start..];
        let end = body.find("\n}").expect("AurryWorkspace closing brace");
        let field_count = body[..end]
            .lines()
            .skip(1)
            .filter(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with("//") && t.contains(':')
            })
            .count();
        assert!(
            field_count <= 24,
            "AurryWorkspace 顶层字段数 ({field_count}) 超过预算 24，请将新状态归入 workspace_state.rs 对应领域舱！"
        );
    }
}
