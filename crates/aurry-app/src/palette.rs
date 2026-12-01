use aurry_proto::{FontScale, ThemePreference};
use gpui_kit::{BoxShadow, Hsla, Pixels, point, px, rgb, rgba};

/// 东方纸墨与矿物器物色彩体系（宣纸微暖浅色 & 曜石哑光深色）
#[derive(Debug, Clone, Copy)]
pub struct InkPalette {
    pub is_dark: bool,
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_subtle: Hsla,
    pub surface_hover: Hsla,
    pub surface_elevated: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_muted: Hsla,
    pub ink_faint: Hsla,
    pub hairline: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_border: Hsla,
    pub jade_ok: Hsla,
    pub jade_soft: Hsla,
    pub amber_warn: Hsla,
    pub amber_soft: Hsla,
    pub cinnabar_danger: Hsla,
    pub cinnabar_soft: Hsla,
}

impl InkPalette {
    pub fn for_theme(theme: ThemePreference) -> Self {
        match theme {
            ThemePreference::PaperLight => Self {
                is_dark: false,
                canvas: rgb(0xF5F4EF).into(),
                surface: rgb(0xFFFFFF).into(),
                surface_subtle: rgb(0xEFECE6).into(),
                surface_hover: rgb(0xE9E5DC).into(),
                surface_elevated: rgb(0xFDFCFA).into(),
                ink_primary: rgb(0x171614).into(),
                ink_secondary: rgb(0x4E4B45).into(),
                ink_muted: rgb(0x827D74).into(),
                ink_faint: rgb(0xB0AAA0).into(),
                hairline: rgba(0x17161412).into(),
                border: rgba(0x1716141F).into(),
                border_strong: rgba(0x17161436).into(),
                accent: rgb(0x1F4E78).into(),
                accent_soft: rgba(0x1F4E7814).into(),
                accent_border: rgba(0x1F4E7842).into(),
                jade_ok: rgb(0x1D6B4B).into(),
                jade_soft: rgba(0x1D6B4B16).into(),
                amber_warn: rgb(0x9E5A1B).into(),
                amber_soft: rgba(0x9E5A1B16).into(),
                cinnabar_danger: rgb(0xB43C36).into(),
                cinnabar_soft: rgba(0xB43C3614).into(),
            },
            ThemePreference::ObsidianDark => Self {
                is_dark: true,
                canvas: rgb(0x101114).into(),
                surface: rgb(0x17191E).into(),
                surface_subtle: rgb(0x131519).into(),
                surface_hover: rgb(0x20232A).into(),
                surface_elevated: rgb(0x1D2027).into(),
                ink_primary: rgb(0xF0EEE9).into(),
                ink_secondary: rgb(0xA9A59D).into(),
                ink_muted: rgb(0x737068).into(),
                ink_faint: rgb(0x4B4943).into(),
                hairline: rgba(0xFFFFFF10).into(),
                border: rgba(0xFFFFFF1A).into(),
                border_strong: rgba(0xFFFFFF2E).into(),
                accent: rgb(0x6CA6DC).into(),
                accent_soft: rgba(0x6CA6DC22).into(),
                accent_border: rgba(0x6CA6DC4F).into(),
                jade_ok: rgb(0x49B082).into(),
                jade_soft: rgba(0x49B08222).into(),
                amber_warn: rgb(0xDF964D).into(),
                amber_soft: rgba(0xDF964D22).into(),
                cinnabar_danger: rgb(0xE06660).into(),
                cinnabar_soft: rgba(0xE0666022).into(),
            },
        }
    }

    /// 册页表卡片与静置面板的双层微浮雕阴影
    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(0x00000052).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000038).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x1716140D).into(),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(-3.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x1716140A).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// 卡片悬停抬升阴影
    pub fn card_hover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(0x00000070).into(),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000048).into(),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x17161419).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(26.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x1716140F).into(),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(7.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// 底部常驻悬浮「对话镇纸（Command Island）」深景深阴影
    pub fn island_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(0x00000088).into(),
                    offset: point(px(0.0), px(14.0)),
                    blur_radius: px(34.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000055).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x17161421).into(),
                    offset: point(px(0.0), px(14.0)),
                    blur_radius: px(32.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x17161412).into(),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// 浮层书签单与道别信笺卡高阶阴影
    pub fn popover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x00000099).into(),
                offset: point(px(0.0), px(18.0)),
                blur_radius: px(42.0),
                spread_radius: px(-4.0),
                inset: false,
            }]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x17161426).into(),
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(40.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x17161412).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }
}

/// 字号比例尺（标准档 vs 舒展护眼大字档）
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct TypeScale {
    pub hero_xl: Pixels,
    pub title_lg: Pixels,
    pub title_md: Pixels,
    pub body: Pixels,
    pub cell: Pixels,
    pub caption: Pixels,
    pub micro: Pixels,
    pub header_height: Pixels,
    pub row_height: Pixels,
}

impl TypeScale {
    pub fn for_scale(scale: FontScale) -> Self {
        match scale {
            FontScale::Standard => Self {
                hero_xl: px(28.0),
                title_lg: px(22.0),
                title_md: px(14.5),
                body: px(13.0),
                cell: px(12.5),
                caption: px(11.5),
                micro: px(10.5),
                header_height: px(36.0),
                row_height: px(33.0),
            },
            FontScale::Relaxed => Self {
                hero_xl: px(32.0),
                title_lg: px(25.0),
                title_md: px(16.5),
                body: px(14.5),
                cell: px(14.0),
                caption: px(13.0),
                micro: px(11.5),
                header_height: px(42.0),
                row_height: px(39.0),
            },
        }
    }
}
