use aurry_proto::{AppSettings, ThemePreference, UiDensity};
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

/// 检索扫描类反馈色调（扫描光束、首行聚焦镜头、锁定角标）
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
                row_hover: rgba(0x38BDF814).into(),
                cell_hover: rgba(0x38BDF826).into(),
                row_highlight: rgba(0x38BDF822).into(),
                col_highlight: rgba(0x38BDF81C).into(),
                crosshair: rgba(0x38BDF838).into(),
                scrollbar_thumb: rgba(0x94A3B866).into(),
                scrollbar_thumb_hover: rgba(0xCBD5E199).into(),
            }
        } else {
            GridTones {
                zebra: rgba(0x0F172A04).into(),
                row_hover: rgba(0x0284C70D).into(),
                cell_hover: rgba(0x0284C71C).into(),
                row_highlight: rgba(0x0284C717).into(),
                col_highlight: rgba(0x0284C712).into(),
                crosshair: rgba(0x0284C726).into(),
                scrollbar_thumb: rgba(0x47556955).into(),
                scrollbar_thumb_hover: rgba(0x33415588).into(),
            }
        }
    }

    pub fn scan(&self) -> ScanTones {
        let beam: Hsla = rgb(0x38BDF8).into();
        let ice: Hsla = rgb(0xE0F2FE).into();
        if self.is_dark {
            ScanTones {
                beam,
                ice,
                lens_fill: rgba(0x0EA5E928).into(),
                badge_bg: rgba(0x0C4A6ECC).into(),
                badge_fg: ice,
            }
        } else {
            ScanTones {
                beam,
                ice,
                lens_fill: rgba(0x38BDF824).into(),
                badge_bg: rgba(0xE0F2FEE6).into(),
                badge_fg: self.accent,
            }
        }
    }

    /// 浮层背后的轻量景深遮罩
    pub fn veil(&self) -> Hsla {
        if self.is_dark {
            rgba(0x02061724).into()
        } else {
            rgba(0x0F172A12).into()
        }
    }

    /// 代码舱展开时顶栏胶囊底色
    pub fn chamber_active_bg(&self) -> Hsla {
        if self.is_dark {
            rgba(0x131D2EFF).into()
        } else {
            rgba(0xEFF6FFFF).into()
        }
    }

    /// 鲜艳填充色（紫晶 / 主色）上的前景文字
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

    /// 主色系浅底标签（库名胶囊等）
    pub fn chip_tint(&self) -> Hsla {
        if self.is_dark {
            rgba(0x13243BFF).into()
        } else {
            rgba(0xE0F2FEFF).into()
        }
    }

    /// 指令坞：胶囊底色 / 按钮 / 按钮悬停 / 列表项悬停
    pub fn dock_pill(&self) -> Hsla {
        if self.is_dark {
            rgba(0x182538FF).into()
        } else {
            rgba(0xEAF2FCFF).into()
        }
    }

    pub fn dock_button(&self) -> Hsla {
        if self.is_dark {
            rgba(0x182032FF).into()
        } else {
            rgba(0xE8EEF6FF).into()
        }
    }

    pub fn dock_button_hover(&self) -> Hsla {
        if self.is_dark {
            rgba(0x212D45FF).into()
        } else {
            rgba(0xDCE6F2FF).into()
        }
    }

    pub fn dock_item_hover(&self) -> Hsla {
        if self.is_dark {
            rgba(0x1D3354FF).into()
        } else {
            rgba(0xE0F2FEFF).into()
        }
    }

    /// 全屏模态遮罩（强 / 常规）
    pub fn scrim_strong(&self) -> Hsla {
        if self.is_dark {
            rgba(0x05080FF0).into()
        } else {
            rgba(0xF1F5F9F2).into()
        }
    }

    pub fn scrim(&self) -> Hsla {
        if self.is_dark {
            rgba(0x050914D6).into()
        } else {
            rgba(0xF1F5F9D8).into()
        }
    }

    /// Markdown 行内代码文字色
    pub fn code_inline(&self) -> Hsla {
        if self.is_dark {
            rgba(0x93C5FDFF).into()
        } else {
            self.accent
        }
    }

    /// 时间轴刻度（常态 / 悬停）
    pub fn tick_dim(&self) -> Hsla {
        if self.is_dark {
            rgba(0xFFFFFF36).into()
        } else {
            rgba(0x0F172A2B).into()
        }
    }

    pub fn tick_hover(&self) -> Hsla {
        if self.is_dark {
            rgba(0xFFFFFF94).into()
        } else {
            rgba(0x0F172A78).into()
        }
    }

    /// 分类图表系列色（前 5 类 + 「其他」）
    pub fn chart_series(&self) -> [Hsla; 6] {
        [
            self.accent,
            self.pulse,
            self.jade_ok,
            self.amber_warn,
            rgb(0xEC4899).into(),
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
