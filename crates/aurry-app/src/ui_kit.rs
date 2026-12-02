use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock, OnceLock};

use aurry_proto::SecurityPosture;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

/// 内嵌官方 Microsoft Cascadia Mono v2407.24 字体（零外部依赖，开箱即享顶级等宽代码字体）
const CASCADIA_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/CascadiaMono-Regular.ttf");
const CASCADIA_MONO_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/CascadiaMono-SemiBold.ttf");

static INSTALLED_LOCAL_FONTS: OnceLock<Vec<String>> = OnceLock::new();
static CASCADIA_LOADED: OnceLock<bool> = OnceLock::new();

/// 等宽数字 OpenType 特性（金额、行号、坐标上下精准对齐）
pub fn tabular_nums() -> FontFeatures {
    TABULAR_NUMS.clone()
}

/// 启动时注册内置 Cascadia Mono 字体，并一次性扫描缓存本机全部可用字体供设置页挑选
pub fn init_font_families(cx: &App) {
    let loaded = cx
        .text_system()
        .add_fonts(vec![
            Cow::Borrowed(CASCADIA_MONO_REGULAR),
            Cow::Borrowed(CASCADIA_MONO_SEMIBOLD),
        ])
        .is_ok();
    let _ = CASCADIA_LOADED.set(loaded);

    let _ = INSTALLED_LOCAL_FONTS.get_or_init(|| {
        let mut seen = BTreeSet::new();
        for name in cx.text_system().all_font_names() {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('.') {
                seen.insert(trimmed.to_string());
            }
        }
        // 将最常用的代码/等宽字体置顶推荐，其后按字母序展示全部本机字体
        let preferred = [
            "Cascadia Mono",
            "Cascadia Code",
            "JetBrains Mono",
            "Maple Mono NF CN",
            "Maple Mono",
            "Sarasa Mono SC",
            "Fira Code",
            "SF Mono",
            "Menlo",
            "Monaco",
            "Consolas",
            "PingFang SC",
        ];
        let mut ordered = Vec::with_capacity(seen.len() + 1);
        for p in preferred {
            if p == "Cascadia Mono" && loaded {
                ordered.push(p.to_string());
                seen.remove(p);
            } else if seen.remove(p) {
                ordered.push(p.to_string());
            }
        }
        ordered.extend(seen);
        ordered
    });
}

/// 读取已缓存的本机可用字体清单（内置 `Cascadia Mono` 置顶）
pub fn local_font_families() -> &'static [String] {
    INSTALLED_LOCAL_FONTS
        .get()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// 默认编程等宽字体（优先使用已内嵌的 `Cascadia Mono`）
pub fn mono_font_family() -> &'static str {
    if CASCADIA_LOADED.get().copied().unwrap_or(false) {
        "Cascadia Mono"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        ".SystemUIFont"
    }
}

/// 安全解析用户指定的编辑器字体（若该字体在本机存在或为内置 Cascadia Mono 则直接使用，否则回退内置 Cascadia Mono，零崩溃）
pub fn resolve_editor_font_family(requested: &str) -> SharedString {
    let trimmed = requested.trim();
    if trimmed == "Cascadia Mono" && CASCADIA_LOADED.get().copied().unwrap_or(false) {
        return "Cascadia Mono".into();
    }
    if local_font_families().iter().any(|n| n == trimmed) {
        return trimmed.to_string().into();
    }
    mono_font_family().into()
}

/// 精工矢量单色 Lucide 图标
pub fn vec_icon(name: IconName, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(name.path())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

/// 精密键盘微键帽（`⌘K` / `⌘E` / `ESC`）
#[allow(dead_code)]
pub fn render_keycap(label: &'static str, pal: InkPalette, ts: TypeScale) -> Div {
    div()
        .px(px(5.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(pal.surface_subtle)
        .border_1()
        .border_color(pal.border)
        .font_family(mono_font_family())
        .text_size(ts.micro)
        .text_color(pal.ink_muted)
        .child(label)
}

/// 安全护栏状态语义色彩与矢量图标
pub fn security_posture_visual(posture: SecurityPosture, pal: InkPalette) -> (IconName, Hsla) {
    match posture {
        SecurityPosture::PublicAirlock => (IconName::ShieldCheck, pal.jade_ok),
        SecurityPosture::TrustedIntranet => (IconName::Link2, pal.accent),
        SecurityPosture::OfflineAirgap => (IconName::WifiOff, pal.amber_warn),
    }
}

/// 全端统一精工毛玻璃搜索仪（内嵌光学放大镜、活跃态光谱微光边框、可选命中计数徽标与一键清零键）
pub fn render_precision_search_box<V: 'static>(
    id: &'static str,
    input: &Entity<InputState>,
    accent: Hsla,
    match_badge: Option<String>,
    pal: InkPalette,
    ts: TypeScale,
    cx: &mut Context<V>,
) -> Div {
    let has_query = !input.read(cx).value().trim().is_empty();
    let clear_input = input.clone();

    div()
        .w_full()
        .h(px(33.0))
        .px(px(11.0))
        .rounded(px(10.0))
        .bg(pal.glass_pill)
        .border_1()
        .border_color(if has_query {
            accent.opacity(0.60)
        } else {
            pal.glass_border
        })
        .hover(|s| {
            s.border_color(if has_query {
                accent
            } else {
                pal.border_strong
            })
        })
        .when(has_query, |d| {
            d.shadow(vec![BoxShadow {
                color: accent.opacity(if pal.is_dark { 0.20 } else { 0.12 }),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(14.0),
                spread_radius: px(-2.0),
                inset: false,
            }])
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(vec_icon(
            IconName::Search,
            13.5,
            if has_query { accent } else { pal.ink_muted },
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(ts.caption)
                .text_color(pal.ink_primary)
                .child(Input::new(input).appearance(false)),
        )
        .when_some(match_badge, |d, badge| {
            d.child(
                div()
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(5.0))
                    .bg(if has_query {
                        accent.opacity(0.14)
                    } else {
                        pal.surface_subtle
                    })
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(px(9.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if has_query { accent } else { pal.ink_faint })
                    .child(badge),
            )
        })
        .when(has_query, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("{}-clear", id)))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(18.0))
                    .rounded_full()
                    .bg(pal.surface_hover)
                    .hover(|s| s.bg(accent.opacity(0.22)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |_this, _, win, cx| {
                        clear_input.update(cx, |st, cx| {
                            st.set_value("", win, cx);
                        });
                        cx.notify();
                    }))
                    .child(vec_icon(IconName::X, 10.5, pal.ink_secondary)),
            )
        })
}
