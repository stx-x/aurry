//! 设计系统令牌（Design Tokens）与视图层守门测试。
//!
//! - 颜色：一律来自 [`crate::palette::InkPalette`] 的语义角色（`pal.grid()`、`pal.scan()`、`pal.scrim()` …），
//!   视图文件中禁止出现 `rgb(0x..)` / `rgba(0x..)` 字面量（由下方测试强制）。
//! - 间距 / 圆角 / 动效：新代码统一使用本模块的阶梯常量，逐步替换散落的魔法数。
//! - 体量：视图文件设置行数上限（棘轮），只允许变小；新功能请拆到独立模块。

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

#[cfg(test)]
mod guard {
    /// 视图源文件（不含 palette.rs 与本文件）
    const VIEW_SOURCES: &[(&str, &str)] = &[
        ("agent_inspector.rs", include_str!("agent_inspector.rs")),
        ("agent_view.rs", include_str!("agent_view.rs")),
        ("ascii_pond.rs", include_str!("ascii_pond.rs")),
        ("control_view.rs", include_str!("control_view.rs")),
        ("export_view.rs", include_str!("export_view.rs")),
        ("folio_view.rs", include_str!("folio_view.rs")),
        ("import_view.rs", include_str!("import_view.rs")),
        ("omni_dock.rs", include_str!("omni_dock.rs")),
        ("sheet_profile.rs", include_str!("sheet_profile.rs")),
        ("sheet_spotlight.rs", include_str!("sheet_spotlight.rs")),
        ("sheet_view.rs", include_str!("sheet_view.rs")),
        ("ui_kit.rs", include_str!("ui_kit.rs")),
        ("workspace.rs", include_str!("workspace.rs")),
    ];

    /// 视图文件行数上限（棘轮：只允许调低，不允许调高）
    const MAX_LINES: &[(&str, usize)] = &[
        ("sheet_view.rs", 4_100),
        ("workspace.rs", 6_350),
        ("agent_view.rs", 3_750),
        ("control_view.rs", 5_350),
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
    fn motion_curves_are_well_formed() {
        use super::motion::*;
        assert!((ease_out(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-6);
        let peak = (0..=100)
            .map(|i| ease_out_back(i as f32 / 100.0))
            .fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.06, "回弹超调应控制在 6% 以内: {peak}");
    }
}
