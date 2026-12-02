use aurry_proto::ThemePreference;
use gpui_kit::{BoxShadow, Hsla, Pixels, point, px, rgb, rgba};

/// 深空黑曜（Deep Orbital Dark）与极地钛白（Polar Titanium Light）精密仪器色彩体系
/// 所有前景色（含 accent_fg / muted / secondary）均经过 WCAG AA/AAA 对比度校准
#[derive(Debug, Clone, Copy)]
pub struct InkPalette {
    pub is_dark: bool,
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_subtle: Hsla,
    pub surface_hover: Hsla,
    pub surface_elevated: Hsla,
    pub glass_hud: Hsla,
    pub glass_panel: Hsla,
    pub glass_panel_soft: Hsla,
    pub glass_pill: Hsla,
    pub glass_border: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_muted: Hsla,
    pub ink_faint: Hsla,
    pub hairline: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub specular_top: Hsla,
    pub accent: Hsla,
    pub accent_fg: Hsla,
    pub accent_soft: Hsla,
    pub accent_border: Hsla,
    pub pulse: Hsla,
    pub pulse_soft: Hsla,
    pub pulse_border: Hsla,
    pub jade_ok: Hsla,
    pub jade_fg: Hsla,
    pub jade_soft: Hsla,
    pub amber_warn: Hsla,
    pub amber_soft: Hsla,
    pub cinnabar_danger: Hsla,
    pub cinnabar_fg: Hsla,
    pub cinnabar_soft: Hsla,
}

impl InkPalette {
    pub fn for_theme(theme: ThemePreference) -> Self {
        match theme {
            ThemePreference::ObsidianDark => Self {
                is_dark: true,
                canvas: rgb(0x07090F).into(),
                surface: rgb(0x0E121B).into(),
                surface_subtle: rgb(0x131824).into(),
                surface_hover: rgb(0x1A2131).into(),
                surface_elevated: rgb(0x161C2A).into(),
                glass_hud: rgba(0x111726F2).into(),
                glass_panel: rgba(0x0B101DCC).into(),
                glass_panel_soft: rgba(0x101728A8).into(),
                glass_pill: rgba(0x141D32B8).into(),
                glass_border: rgba(0xFFFFFF22).into(),
                ink_primary: rgb(0xEDF2FA).into(),
                ink_secondary: rgb(0xB4C0D3).into(),
                ink_muted: rgb(0x7B8AA3).into(),
                ink_faint: rgb(0x4E5C73).into(),
                hairline: rgba(0xFFFFFF0D).into(),
                border: rgba(0xFFFFFF18).into(),
                border_strong: rgba(0xFFFFFF2B).into(),
                specular_top: rgba(0xFFFFFF1F).into(),
                accent: rgb(0x38BDF8).into(),
                accent_fg: rgb(0x04101B).into(),
                accent_soft: rgba(0x38BDF81C).into(),
                accent_border: rgba(0x38BDF855).into(),
                pulse: rgb(0x818CF8).into(),
                pulse_soft: rgba(0x818CF81E).into(),
                pulse_border: rgba(0x818CF854).into(),
                jade_ok: rgb(0x34D399).into(),
                jade_fg: rgb(0x041610).into(),
                jade_soft: rgba(0x34D3991C).into(),
                amber_warn: rgb(0xFBBF24).into(),
                amber_soft: rgba(0xFBBF241C).into(),
                cinnabar_danger: rgb(0xF87171).into(),
                cinnabar_fg: rgb(0x1A0404).into(),
                cinnabar_soft: rgba(0xF871711E).into(),
            },
            ThemePreference::PaperLight => Self {
                is_dark: false,
                canvas: rgb(0xF1F4F9).into(),
                surface: rgb(0xFFFFFF).into(),
                surface_subtle: rgb(0xE8EEF6).into(),
                surface_hover: rgb(0xDFE7F2).into(),
                surface_elevated: rgb(0xFFFFFF).into(),
                glass_hud: rgba(0xFFFFFFF5).into(),
                glass_panel: rgba(0xFFFFFFD9).into(),
                glass_panel_soft: rgba(0xF6F9FED0).into(),
                glass_pill: rgba(0xFFFFFFE6).into(),
                glass_border: rgba(0x0F172A1E).into(),
                ink_primary: rgb(0x0B1220).into(),
                ink_secondary: rgb(0x334155).into(),
                ink_muted: rgb(0x64748B).into(),
                ink_faint: rgb(0x94A3B8).into(),
                hairline: rgba(0x0F172A0E).into(),
                border: rgba(0x0F172A1A).into(),
                border_strong: rgba(0x0F172A2E).into(),
                specular_top: rgba(0xFFFFFFCC).into(),
                accent: rgb(0x0284C7).into(),
                accent_fg: rgb(0xFFFFFF).into(),
                accent_soft: rgba(0x0284C714).into(),
                accent_border: rgba(0x0284C748).into(),
                pulse: rgb(0x4F46E5).into(),
                pulse_soft: rgba(0x4F46E514).into(),
                pulse_border: rgba(0x4F46E545).into(),
                jade_ok: rgb(0x059669).into(),
                jade_fg: rgb(0xFFFFFF).into(),
                jade_soft: rgba(0x05966914).into(),
                amber_warn: rgb(0xD97706).into(),
                amber_soft: rgba(0xD9770616).into(),
                cinnabar_danger: rgb(0xDC2626).into(),
                cinnabar_fg: rgb(0xFFFFFF).into(),
                cinnabar_soft: rgba(0xDC262614).into(),
            },
        }
    }

    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(0x00000066).into(),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000040).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x0F172A0E).into(),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0F172A08).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    pub fn card_hover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(0x38BDF824).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000080).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x0284C718).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0F172A18).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(26.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ]
        }
    }

    /// 科幻悬浮指令舱深景深微光阴影
    pub fn hud_glow_shadow(&self, intense: bool) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(if intense { 0x38BDF842 } else { 0x38BDF822 }).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(if intense { 28.0 } else { 18.0 }),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x000000B8).into(),
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(44.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(if intense { 0x0284C72E } else { 0x0284C716 }).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(if intense { 24.0 } else { 14.0 }),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0F172A24).into(),
                    offset: point(px(0.0), px(16.0)),
                    blur_radius: px(38.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
            ]
        }
    }

    /// 悬浮透明毛玻璃面板深空景深阴影（自带细微光谱环境光晕）
    pub fn glass_panel_shadow(&self, glow: Option<Hsla>) -> Vec<BoxShadow> {
        let mut shadows = Vec::with_capacity(3);
        if let Some(c) = glow {
            shadows.push(BoxShadow {
                color: c.opacity(if self.is_dark { 0.16 } else { 0.10 }),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(28.0),
                spread_radius: px(-4.0),
                inset: false,
            });
        }
        if self.is_dark {
            shadows.push(BoxShadow {
                color: rgba(0x00000099).into(),
                offset: point(px(0.0), px(14.0)),
                blur_radius: px(36.0),
                spread_radius: px(-8.0),
                inset: false,
            });
            shadows.push(BoxShadow {
                color: rgba(0xFFFFFF12).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            });
        } else {
            shadows.push(BoxShadow {
                color: rgba(0x0F172A16).into(),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(32.0),
                spread_radius: px(-6.0),
                inset: false,
            });
            shadows.push(BoxShadow {
                color: rgba(0xFFFFFFDD).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            });
        }
        shadows
    }

    pub fn popover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x000000B0).into(),
                offset: point(px(0.0), px(18.0)),
                blur_radius: px(42.0),
                spread_radius: px(-4.0),
                inset: false,
            }]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x0F172A24).into(),
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(40.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0F172A10).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }
}

/// 动态字号比例尺（由偏好页连续滑块实时驱动界面与编辑器字号）
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct TypeScale {
    pub hero_xl: Pixels,
    pub title_lg: Pixels,
    pub title_md: Pixels,
    pub body: Pixels,
    pub cell: Pixels,
    pub code: Pixels,
    pub caption: Pixels,
    pub micro: Pixels,
    pub header_height: Pixels,
    pub row_height: Pixels,
}

impl TypeScale {
    pub fn from_sizes(ui_px: f32, editor_px: f32) -> Self {
        let base = ui_px.clamp(11.0, 17.0);
        let code = editor_px.clamp(11.0, 22.0);
        let scale_ratio = base / 13.0;
        Self {
            hero_xl: px((30.0 * scale_ratio).clamp(24.0, 40.0)),
            title_lg: px((17.5 * scale_ratio).clamp(15.0, 23.0)),
            title_md: px((14.5 * scale_ratio).clamp(12.5, 19.0)),
            body: px(base),
            cell: px((base - 0.5).max(10.5)),
            code: px(code),
            caption: px((base - 1.0).max(10.5)),
            micro: px((base - 2.3).max(9.5)),
            header_height: px((36.0 * scale_ratio).clamp(32.0, 44.0)),
            row_height: px((32.0 * scale_ratio).clamp(28.0, 40.0)),
        }
    }
}
