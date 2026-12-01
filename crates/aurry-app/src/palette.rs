use aurry_proto::{FontScale, ThemePreference};
use gpui_kit::{Hsla, Pixels, px, rgb, rgba};

/// 东方纸墨器物色彩体系（宣纸微暖浅色 & 曜石哑光深色）
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct InkPalette {
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_subtle: Hsla,
    pub surface_elevated: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_muted: Hsla,
    pub ink_faint: Hsla,
    pub hairline: Hsla,
    pub border_strong: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub jade_ok: Hsla,
    pub amber_warn: Hsla,
    pub amber_soft: Hsla,
    pub cinnabar_danger: Hsla,
}

impl InkPalette {
    pub fn for_theme(theme: ThemePreference) -> Self {
        match theme {
            ThemePreference::PaperLight => Self {
                canvas: rgb(0xF8F7F4).into(),
                surface: rgb(0xFFFFFF).into(),
                surface_subtle: rgb(0xF2F0EB).into(),
                surface_elevated: rgb(0xFCFBF9).into(),
                ink_primary: rgb(0x1C1B19).into(),
                ink_secondary: rgb(0x57544F).into(),
                ink_muted: rgb(0x8C877E).into(),
                ink_faint: rgb(0xB5B0A6).into(),
                hairline: rgba(0x1C1B1914).into(),
                border_strong: rgba(0x1C1B1929).into(),
                accent: rgb(0x2B5B84).into(),
                accent_soft: rgba(0x2B5B841A).into(),
                jade_ok: rgb(0x2E6F52).into(),
                amber_warn: rgb(0xA86224).into(),
                amber_soft: rgba(0xA862241A).into(),
                cinnabar_danger: rgb(0xB8433E).into(),
            },
            ThemePreference::ObsidianDark => Self {
                canvas: rgb(0x131315).into(),
                surface: rgb(0x1B1B1F).into(),
                surface_subtle: rgb(0x17171A).into(),
                surface_elevated: rgb(0x222227).into(),
                ink_primary: rgb(0xECEAE4).into(),
                ink_secondary: rgb(0xA6A29A).into(),
                ink_muted: rgb(0x706D66).into(),
                ink_faint: rgb(0x4A4843).into(),
                hairline: rgba(0xFFFFFF14).into(),
                border_strong: rgba(0xFFFFFF29).into(),
                accent: rgb(0x6BA4D8).into(),
                accent_soft: rgba(0x6BA4D824).into(),
                jade_ok: rgb(0x4FA37C).into(),
                amber_warn: rgb(0xD9934E).into(),
                amber_soft: rgba(0xD9934E24).into(),
                cinnabar_danger: rgb(0xD96560).into(),
            },
        }
    }
}

/// 字号比例尺（标准档 vs 舒展护眼大字档）
#[derive(Debug, Clone, Copy)]
pub struct TypeScale {
    pub title_lg: Pixels,
    pub title_md: Pixels,
    pub body: Pixels,
    pub cell: Pixels,
    pub caption: Pixels,
    pub micro: Pixels,
    pub row_height: Pixels,
}

impl TypeScale {
    pub fn for_scale(scale: FontScale) -> Self {
        match scale {
            FontScale::Standard => Self {
                title_lg: px(23.0),
                title_md: px(15.0),
                body: px(13.0),
                cell: px(12.5),
                caption: px(11.5),
                micro: px(10.5),
                row_height: px(32.0),
            },
            FontScale::Relaxed => Self {
                title_lg: px(26.0),
                title_md: px(17.0),
                body: px(14.5),
                cell: px(14.0),
                caption: px(13.0),
                micro: px(11.5),
                row_height: px(38.0),
            },
        }
    }
}
