use std::sync::{Arc, LazyLock};

use aurry_proto::SecurityPosture;
use gpui_kit::assets::IconName;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

/// 等宽数字 OpenType 特性（确保金额、行号、耗时上下严丝合缝对齐）
pub fn tabular_nums() -> FontFeatures {
    TABULAR_NUMS.clone()
}

/// 跨平台高辨识度等宽代码字体名
pub fn mono_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "SF Mono"
    }
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "monospace"
    }
}

/// 纯矢量单色 Lucide 图标（彻底告别廉价卡通系统 Emoji）
pub fn vec_icon(name: IconName, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(name.path())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

/// 机械雕琢质感快捷键微键帽（如 `⌘K` / `⌘/` / `ESC`）
pub fn render_keycap(label: &'static str, pal: InkPalette, ts: TypeScale) -> Div {
    div()
        .px(px(5.5))
        .py(px(1.5))
        .rounded(px(4.5))
        .bg(pal.surface_subtle)
        .border_1()
        .border_color(pal.border)
        .font_family(mono_font_family())
        .text_size(ts.micro)
        .text_color(pal.ink_muted)
        .child(label)
}

/// Aurry 器物品牌印记徽章（用于迎宾画卷主视觉锚点）
pub fn render_aurry_emblem(pal: InkPalette) -> Div {
    div()
        .size(px(52.0))
        .rounded(px(15.0))
        .bg(pal.accent)
        .shadow(pal.card_hover_shadow())
        .border_1()
        .border_color(rgba(0xFFFFFF2E))
        .flex()
        .items_center()
        .justify_center()
        .relative()
        .child(vec_icon(IconName::Layers, 24.0, gpui_kit::white()))
        .child(
            div()
                .absolute()
                .top(px(7.0))
                .right(px(7.0))
                .child(vec_icon(IconName::Sparkle, 10.0, rgba(0xFFFFFFCC).into())),
        )
}

/// 根据当前安全境界返回对应的单色矢量图标与语义点缀色
pub fn security_posture_visual(posture: SecurityPosture, pal: InkPalette) -> (IconName, Hsla) {
    match posture {
        SecurityPosture::PublicAirlock => (IconName::ShieldCheck, pal.jade_ok),
        SecurityPosture::TrustedIntranet => (IconName::Link2, pal.accent),
        SecurityPosture::OfflineAirgap => (IconName::WifiOff, pal.amber_warn),
    }
}
