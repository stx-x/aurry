use aurry_proto::{AppSettings, ThemePreference, UiDensity};
use gpui_kit::{BoxShadow, Hsla, Pixels, point, px, rgb, rgba};

/// 极净单色精密主义（Linear / Zed / Raycast 级中性石墨与纯白发丝线体系）
/// 原则：零彩色霓虹外发光 · 严格中性明度阶梯 · 全场单一克制靛蓝强调色 · 低饱和语义信号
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
                canvas: rgb(0x0B0B0D).into(),
                surface: rgb(0x111114).into(),
                surface_subtle: rgb(0x16161A).into(),
                surface_hover: rgb(0x1D1D22).into(),
                surface_elevated: rgb(0x17171C).into(),
                glass_hud: rgba(0x151519FA).into(),
                glass_panel: rgba(0x121216F6).into(),
                glass_panel_soft: rgba(0x16161AE8).into(),
                glass_pill: rgba(0x1A1A20F0).into(),
                glass_border: rgba(0xFFFFFF18).into(),
                ink_primary: rgb(0xEDEDEF).into(),
                ink_secondary: rgb(0xA1A1AA).into(),
                ink_muted: rgb(0x71717A).into(),
                ink_faint: rgb(0x52525B).into(),
                hairline: rgba(0xFFFFFF0F).into(),
                border: rgba(0xFFFFFF17).into(),
                border_strong: rgba(0xFFFFFF24).into(),
                accent: rgb(0x6E7BF2).into(),
                accent_fg: rgb(0xFFFFFF).into(),
                accent_soft: rgba(0x6E7BF220).into(),
                accent_border: rgba(0x6E7BF252).into(),
                pulse: rgb(0x8E97F5).into(),
                pulse_soft: rgba(0x8E97F51D).into(),
                pulse_border: rgba(0x8E97F54A).into(),
                jade_ok: rgb(0x3DA67A).into(),
                jade_fg: rgb(0xFFFFFF).into(),
                jade_soft: rgba(0x3DA67A1C).into(),
                amber_warn: rgb(0xD69E3B).into(),
                amber_soft: rgba(0xD69E3B1C).into(),
                cinnabar_danger: rgb(0xDF5B5B).into(),
                cinnabar_fg: rgb(0xFFFFFF).into(),
                cinnabar_soft: rgba(0xDF5B5B1E).into(),
            },
            ThemePreference::PaperLight => Self {
                is_dark: false,
                canvas: rgb(0xF7F7F8).into(),
                surface: rgb(0xFFFFFF).into(),
                surface_subtle: rgb(0xF1F1F3).into(),
                surface_hover: rgb(0xE8E8EC).into(),
                surface_elevated: rgb(0xFFFFFF).into(),
                glass_hud: rgba(0xFFFFFFFA).into(),
                glass_panel: rgba(0xFFFFFFF5).into(),
                glass_panel_soft: rgba(0xF8F8FAF0).into(),
                glass_pill: rgba(0xF3F3F5F2).into(),
                glass_border: rgba(0x00000014).into(),
                ink_primary: rgb(0x111113).into(),
                ink_secondary: rgb(0x4A4A52).into(),
                ink_muted: rgb(0x71717A).into(),
                ink_faint: rgb(0xA1A1AA).into(),
                hairline: rgba(0x00000010).into(),
                border: rgba(0x00000018).into(),
                border_strong: rgba(0x00000026).into(),
                accent: rgb(0x4F5AD4).into(),
                accent_fg: rgb(0xFFFFFF).into(),
                accent_soft: rgba(0x4F5AD414).into(),
                accent_border: rgba(0x4F5AD440).into(),
                pulse: rgb(0x5E6AD2).into(),
                pulse_soft: rgba(0x5E6AD212).into(),
                pulse_border: rgba(0x5E6AD238).into(),
                jade_ok: rgb(0x22855B).into(),
                jade_fg: rgb(0xFFFFFF).into(),
                jade_soft: rgba(0x22855B14).into(),
                amber_warn: rgb(0xB57614).into(),
                amber_soft: rgba(0xB5761414).into(),
                cinnabar_danger: rgb(0xC73A3A).into(),
                cinnabar_fg: rgb(0xFFFFFF).into(),
                cinnabar_soft: rgba(0xC73A3A14).into(),
            },
        }
    }

    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x00000050).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(-2.0),
                inset: false,
            }]
        } else {
            vec![BoxShadow {
                color: rgba(0x0000000A).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(-2.0),
                inset: false,
            }]
        }
    }

    pub fn card_hover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x0000006E).into(),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(18.0),
                spread_radius: px(-4.0),
                inset: false,
            }]
        } else {
            vec![BoxShadow {
                color: rgba(0x00000012).into(),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(18.0),
                spread_radius: px(-4.0),
                inset: false,
            }]
        }
    }

    /// 极净中性物理浮层阴影（零彩色霓虹光晕）
    pub fn hud_glow_shadow(&self, intense: bool) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba(if intense { 0x000000B0 } else { 0x00000088 }).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(32.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000044).into(),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: rgba(if intense { 0x0000001A } else { 0x00000012 }).into(),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0000000B).into(),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// 极净面板物理浮起阴影（零外发光染色）
    pub fn glass_panel_shadow(&self, _glow: Option<Hsla>) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x0000008C).into(),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(28.0),
                spread_radius: px(-6.0),
                inset: false,
            }]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x00000014).into(),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(26.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x00000008).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    pub fn popover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow {
                color: rgba(0x000000A8).into(),
                offset: point(px(0.0), px(14.0)),
                blur_radius: px(34.0),
                spread_radius: px(-4.0),
                inset: false,
            }]
        } else {
            vec![
                BoxShadow {
                    color: rgba(0x00000018).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(32.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba(0x0000000A).into(),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }
}

/// 数据表格交互色调（斑马纹、悬停、行列高亮、滚动条）
#[derive(Debug, Clone, Copy)]
pub struct GridTones {
    pub zebra: Hsla,
    pub row_hover: Hsla,
    pub cell_hover: Hsla,
    pub row_highlight: Hsla,
    pub col_highlight: Hsla,
    pub crosshair: Hsla,
    pub scrollbar_thumb: Hsla,
    pub scrollbar_thumb_hover: Hsla,
}

/// 检索扫描类反馈色调（检索高亮与焦点角标）
#[derive(Debug, Clone, Copy)]
pub struct ScanTones {
    pub beam: Hsla,
    pub ice: Hsla,
    pub lens_fill: Hsla,
    pub badge_bg: Hsla,
    pub badge_fg: Hsla,
}

impl InkPalette {
    pub fn grid(&self) -> GridTones {
        if self.is_dark {
            GridTones {
                zebra: rgba(0xFFFFFF04).into(),
                row_hover: rgba(0xFFFFFF08).into(),
                cell_hover: rgba(0x6E7BF220).into(),
                row_highlight: rgba(0x6E7BF21C).into(),
                col_highlight: rgba(0x6E7BF216).into(),
                crosshair: rgba(0x6E7BF232).into(),
                scrollbar_thumb: rgba(0xA1A1AA4D).into(),
                scrollbar_thumb_hover: rgba(0xD4D4D880).into(),
            }
        } else {
            GridTones {
                zebra: rgba(0x00000003).into(),
                row_hover: rgba(0x00000006).into(),
                cell_hover: rgba(0x4F5AD414).into(),
                row_highlight: rgba(0x4F5AD412).into(),
                col_highlight: rgba(0x4F5AD40D).into(),
                crosshair: rgba(0x4F5AD41E).into(),
                scrollbar_thumb: rgba(0x71717A45).into(),
                scrollbar_thumb_hover: rgba(0x52525B78).into(),
            }
        }
    }

    pub fn scan(&self) -> ScanTones {
        let beam = self.accent;
        let ice: Hsla = rgb(0xEEF0FE).into();
        if self.is_dark {
            ScanTones {
                beam,
                ice,
                lens_fill: rgba(0x6E7BF224).into(),
                badge_bg: rgba(0x2D3366CC).into(),
                badge_fg: ice,
            }
        } else {
            ScanTones {
                beam,
                ice,
                lens_fill: rgba(0x4F5AD41A).into(),
                badge_bg: rgba(0xEEF0FEF0).into(),
                badge_fg: self.accent,
            }
        }
    }

    /// 浮层背后的轻量景深遮罩
    pub fn veil(&self) -> Hsla {
        if self.is_dark {
            rgba(0x00000038).into()
        } else {
            rgba(0x00000010).into()
        }
    }

    /// 代码舱展开时顶栏微高亮底色
    pub fn chamber_active_bg(&self) -> Hsla {
        if self.is_dark {
            rgba(0x1B1B24FF).into()
        } else {
            rgba(0xF0F1FAFF).into()
        }
    }

    /// 实色强调按钮上的前景文字
    pub fn on_vivid(&self) -> Hsla {
        rgb(0xFFFFFF).into()
    }

    /// 琥珀填充色上的前景文字
    pub fn on_amber(&self) -> Hsla {
        rgb(0x1A1102).into()
    }

    /// 开关拨钮
    pub fn toggle_knob(&self) -> Hsla {
        rgb(0xFFFFFF).into()
    }

    /// 全屏模态遮罩（强 / 常规）
    pub fn scrim_strong(&self) -> Hsla {
        if self.is_dark {
            rgba(0x09090BF0).into()
        } else {
            rgba(0xF4F4F5F2).into()
        }
    }

    pub fn scrim(&self) -> Hsla {
        if self.is_dark {
            rgba(0x09090BD6).into()
        } else {
            rgba(0xF4F4F5D8).into()
        }
    }

    /// Markdown 行内代码文字色
    pub fn code_inline(&self) -> Hsla {
        if self.is_dark {
            rgba(0xA5B4FCFF).into()
        } else {
            self.accent
        }
    }

    /// 时间轴刻度（常态 / 悬停）
    pub fn tick_dim(&self) -> Hsla {
        if self.is_dark {
            rgba(0xFFFFFF2E).into()
        } else {
            rgba(0x00000024).into()
        }
    }

    pub fn tick_hover(&self) -> Hsla {
        if self.is_dark {
            rgba(0xFFFFFF8C).into()
        } else {
            rgba(0x00000072).into()
        }
    }

    /// 分类图表系列色（低饱和高级色盘）
    pub fn chart_series(&self) -> [Hsla; 6] {
        [
            self.accent,
            self.jade_ok,
            self.amber_warn,
            self.cinnabar_danger,
            rgb(0x9E7CEB).into(),
            self.ink_faint,
        ]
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
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self::from_sizes_and_density(
            settings.ui_font_size,
            settings.editor_font_size,
            settings.ui_density,
        )
    }

    pub fn from_sizes_and_density(ui_px: f32, editor_px: f32, density: UiDensity) -> Self {
        let base = ui_px.clamp(11.0, 17.0);
        let code = editor_px.clamp(11.0, 22.0);
        let scale_ratio = base / 13.0;
        let (header_h, row_h) = match density {
            UiDensity::Compact => (
                (30.0 * scale_ratio).clamp(27.0, 38.0),
                (25.0 * scale_ratio).clamp(22.0, 33.0),
            ),
            UiDensity::Comfortable => (
                (36.0 * scale_ratio).clamp(32.0, 44.0),
                (32.0 * scale_ratio).clamp(28.0, 40.0),
            ),
        };
        Self {
            hero_xl: px((30.0 * scale_ratio).clamp(24.0, 40.0)),
            title_lg: px((17.5 * scale_ratio).clamp(15.0, 23.0)),
            title_md: px((14.5 * scale_ratio).clamp(12.5, 19.0)),
            body: px(base),
            cell: px((base - 0.5).max(10.5)),
            code: px(code),
            caption: px((base - 1.0).max(10.5)),
            micro: px((base - 2.3).max(9.5)),
            header_height: px(header_h),
            row_height: px(row_h),
        }
    }
}
