use aurry_proto::{CompletionKind, SpatialStage, WorkbenchAction};
use aurry_storage::cn_format::{format_warm_time, matches_pinyin_query};
use aurry_storage::quote_ident;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    mono_font_family, render_keycap, security_posture_visual, vec_icon,
};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    pub(crate) fn render_security_seal(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let posture = self.snapshot.settings.security_posture;
        let (icon, tint) = security_posture_visual(posture, pal);

        div()
            .id("top-security-seal")
            .cursor_pointer()
            .px(px(11.0))
            .py(px(5.5))
            .rounded(px(8.5))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .hover(|s| s.border_color(pal.border_strong).bg(pal.surface_hover))
            .flex()
            .items_center()
            .gap(px(6.5))
            .text_size(ts.caption)
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.ink_secondary)
            .on_click(cx.listener(|this, _, window, cx| {
                this.apply_action(
                    WorkbenchAction::SwitchStage(SpatialStage::Control),
                    "用户",
                    window,
                    cx,
                );
            }))
            .child(vec_icon(icon, 13.5, tint))
            .child(posture.badge_label())
    }

    pub(crate) fn render_floating_omni_dock(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let raw_val = self.omni_input.read(cx).value().to_string();
        let at_query: Option<(usize, String)> = raw_val.rfind('@').and_then(|pos| {
            let tail = &raw_val[pos + 1..];
            if tail.contains(char::is_whitespace) {
                None
            } else {
                Some((pos, tail.to_string()))
            }
        });

        let focused_col = self.focused_column.clone();
        let focused_tbl = self.snapshot.focused_table.clone();
        let in_sheet = self.snapshot.stage == SpatialStage::Sheet;

        div()
            .absolute()
            .bottom(px(20.0))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(9.0))
            // 1. `@` 拼音首字母极速唤起浮窗（免打长表名与长字段名）
            .when_some(at_query, |el, (at_byte_pos, q_str)| {
                let matches: Vec<_> = self
                    .snapshot
                    .completions
                    .iter()
                    .filter(|c| {
                        matches_pinyin_query(
                            &c.display_name,
                            &c.pinyin_initials,
                            &c.pinyin_full,
                            &q_str,
                        )
                    })
                    .take(6)
                    .cloned()
                    .collect();

                if matches.is_empty() {
                    return el;
                }

                el.child(
                    div()
                        .w(px(652.0))
                        .p(px(8.0))
                        .rounded(px(12.0))
                        .bg(pal.surface_elevated)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("点选直接引用表名或字段名（支持拼音首字母如 @sfje）："),
                        )
                        .children(matches.into_iter().enumerate().map(|(i, item)| {
                            let icon = match item.kind {
                                CompletionKind::Table => IconName::Table2,
                                CompletionKind::Column => IconName::Columns3,
                                CompletionKind::Schema => IconName::Layers,
                            };
                            let prefix_keep = raw_val[..at_byte_pos].to_string();
                            let is_sql_mode = ["select ", "update ", "delete ", "from ", "where "]
                                .iter()
                                .any(|kw| prefix_keep.to_ascii_lowercase().contains(kw));
                            let replacement = if is_sql_mode {
                                item.insert_sql.clone()
                            } else {
                                format!("「{}」", item.display_name)
                            };

                            div()
                                .id(("at-mention-item", i))
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(6.5))
                                .rounded(px(8.0))
                                .hover(|s| s.bg(pal.accent_soft))
                                .flex()
                                .items_center()
                                .justify_between()
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    let next_text = format!("{}{} ", prefix_keep, replacement);
                                    this.omni_input.update(cx, |st, cx| {
                                        st.set_value(next_text, win, cx);
                                        st.focus(win, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(vec_icon(icon, 13.5, pal.accent))
                                        .child(
                                            div()
                                                .text_size(ts.body)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.ink_primary)
                                                .child(item.display_name),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(ts.micro)
                                                .text_color(pal.accent)
                                                .child(format!("@{}", item.pinyin_initials)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(item.context_hint),
                                )
                        })),
                )
            })
            // 2. 情境灵光胶囊带（指向某列时零打字一键直排/频次/去重；或在单表下提供全表画像与修改预演体验）
            .when(in_sheet, |el| {
                if let Some(col_name) = focused_col {
                    let c_asc = col_name.clone();
                    let c_desc = col_name.clone();
                    let tbl_freq = focused_tbl.clone();
                    let c_freq = col_name.clone();
                    el.child(
                        div()
                            .px(px(12.0))
                            .py(px(4.5))
                            .rounded_full()
                            .bg(pal.surface_elevated)
                            .shadow(pal.card_shadow())
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(vec_icon(IconName::Sparkles, 11.5, pal.accent))
                                    .child(format!("已指向「{}」", col_name)),
                            )
                            .child(self.render_quick_chip(
                                "chip-col-asc",
                                IconName::ArrowUp,
                                "升序 / 拼音正序",
                                pal,
                                ts,
                                cx,
                                move |this, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::SortByColumn {
                                            column: c_asc.clone(),
                                            descending: false,
                                        },
                                        "智能搭档",
                                        win,
                                        cx,
                                    );
                                },
                            ))
                            .child(self.render_quick_chip(
                                "chip-col-desc",
                                IconName::ArrowDown,
                                "从高到低排",
                                pal,
                                ts,
                                cx,
                                move |this, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::SortByColumn {
                                            column: c_desc.clone(),
                                            descending: true,
                                        },
                                        "智能搭档",
                                        win,
                                        cx,
                                    );
                                },
                            ))
                            .child(self.render_quick_chip(
                                "chip-col-dedup",
                                IconName::Layers,
                                "看唯一值",
                                pal,
                                ts,
                                cx,
                                |this, win, cx| {
                                    this.handle_omni_submit("去重", win, cx);
                                },
                            ))
                            .when_some(tbl_freq, |d, tbl| {
                                d.child(self.render_quick_chip(
                                    "chip-col-freq",
                                    IconName::Activity,
                                    "各值频次分布",
                                    pal,
                                    ts,
                                    cx,
                                    move |this, win, cx| {
                                        let qc = quote_ident(&c_freq);
                                        let sql = format!(
                                            "SELECT {}, COUNT(*) AS 笔数 FROM {} GROUP BY {} ORDER BY 笔数 DESC",
                                            qc,
                                            tbl.qualified_sql(),
                                            qc
                                        );
                                        this.apply_action(
                                            WorkbenchAction::ExecuteSheetSql {
                                                sql,
                                                summary_tag: Some(format!(
                                                    "「{}」频次统计",
                                                    c_freq
                                                )),
                                            },
                                            "智能搭档",
                                            win,
                                            cx,
                                        );
                                    },
                                ))
                            }),
                    )
                } else if let Some(tbl) = focused_tbl.filter(|t| !t.is_view) {
                    let tbl_sum = tbl.clone();
                    let is_subsidy_demo = tbl.name == "民生补贴发放明细";
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(self.render_quick_chip(
                                "chip-tbl-profile",
                                IconName::Activity,
                                "全表字段统计画像",
                                pal,
                                ts,
                                cx,
                                move |this, win, cx| {
                                    let sql = format!(
                                        "SUMMARIZE SELECT * FROM {}",
                                        tbl_sum.qualified_sql()
                                    );
                                    this.apply_action(
                                        WorkbenchAction::ExecuteSheetSql {
                                            sql,
                                            summary_tag: Some(format!(
                                                "《{}》统计画像",
                                                tbl_sum.name
                                            )),
                                        },
                                        "智能搭档",
                                        win,
                                        cx,
                                    );
                                },
                            ))
                            .when(is_subsidy_demo, |d| {
                                d.child(self.render_quick_chip(
                                    "chip-demo-diff",
                                    IconName::GitCompareArrows,
                                    "演练：批量上调待复核补贴 500 元（体验原地预演）",
                                    pal,
                                    ts,
                                    cx,
                                    |this, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::ExecuteSheetSql {
                                                sql: "UPDATE 原始底册.民生补贴发放明细 SET 实发金额 = 实发金额 + 500 WHERE 核验状态 = '待复核'".into(),
                                                summary_tag: None,
                                            },
                                            "智能搭档",
                                            win,
                                            cx,
                                        );
                                    },
                                ))
                            }),
                    )
                } else {
                    el
                }
            })
            // 3. 搭档一句话温润回执气泡
            .when_some(self.partner_whisper.clone(), |el, msg| {
                el.child(
                    div()
                        .w(px(652.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .rounded(px(12.0))
                        .bg(pal.surface_elevated)
                        .shadow(pal.card_shadow())
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .text_size(ts.caption)
                        .text_color(pal.ink_secondary)
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .child(vec_icon(IconName::Sparkles, 14.0, pal.accent))
                                .child(div().flex_1().child(msg)),
                        )
                        .child(
                            div()
                                .id("dismiss-whisper")
                                .cursor_pointer()
                                .p(px(3.0))
                                .rounded(px(5.0))
                                .hover(|s| s.bg(pal.surface_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.partner_whisper = None;
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                        ),
                )
            })
            // 4. 主对话镇纸（Spotlight / Linear 级深景深悬浮岛）
            .child(
                div()
                    .w(px(652.0))
                    .pl(px(11.0))
                    .pr(px(9.0))
                    .py(px(7.0))
                    .rounded(px(15.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.island_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(28.0))
                            .rounded(px(8.5))
                            .bg(pal.accent_soft)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(vec_icon(IconName::Sparkles, 14.5, pal.accent)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.omni_input).appearance(false)),
                    )
                    .child(render_keycap("⌘K", pal, ts))
                    .child(
                        div()
                            .id("omni-submit-btn")
                            .cursor_pointer()
                            .size(px(29.0))
                            .rounded(px(8.5))
                            .bg(pal.accent)
                            .hover(|s| s.opacity(0.9))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, win, cx| {
                                let raw = this.omni_input.read(cx).value().to_string();
                                let trimmed = raw.trim().to_string();
                                if !trimmed.is_empty() {
                                    this.omni_input.update(cx, |s, cx| s.set_value("", win, cx));
                                    this.handle_omni_submit(&trimmed, win, cx);
                                }
                            }))
                            .child(vec_icon(IconName::CornerDownLeft, 13.5, gpui_kit::white())),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_quick_chip(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_full()
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .hover(|s| {
                s.border_color(pal.accent)
                    .bg(pal.accent_soft)
                    .text_color(pal.accent)
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(ts.micro)
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.ink_secondary)
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(vec_icon(icon, 11.5, pal.accent))
            .child(label)
    }

    pub(crate) fn render_db_switcher_sheet(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let has_tables = !self.snapshot.folio_cards.is_empty();
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .id("db-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.db_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("db-menu-card")
                    .absolute()
                    .top(px(84.0))
                    .left(px(56.0))
                    .w(px(316.0))
                    .p(px(8.0))
                    .rounded(px(13.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(is_mem && has_tables, |el| {
                        el.child(self.render_menu_row(
                            "menu-save-mem-db",
                            IconName::Save,
                            pal.accent,
                            "将当前内存库存为正式用户库…",
                            true,
                            pal,
                            ts,
                            cx,
                            |this, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_save_memory_db(false, win, cx);
                            },
                        ))
                    })
                    .child(self.render_menu_row(
                        "menu-open-mem",
                        IconName::Sparkle,
                        pal.amber_warn,
                        "开启全新空白内存工作台",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.apply_action(
                                WorkbenchAction::OpenMemoryWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-create-user-db",
                        IconName::Plus,
                        pal.jade_ok,
                        "新建本地用户数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(true, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-open-user-db",
                        IconName::FolderOpen,
                        pal.ink_secondary,
                        "打开已有用户数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(false, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-attach-ref-db",
                        IconName::Link2,
                        pal.ink_secondary,
                        "挂载只读外部参考库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_attach_external(win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-seed-demo",
                        IconName::Sparkles,
                        pal.accent,
                        "载入中文审计示例表体验",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.apply_action(
                                WorkbenchAction::SeedSampleAuditWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    .when(!recents.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .children(recents.into_iter().enumerate().map(|(i, r)| {
                                let p = r.path.clone();
                                div()
                                    .id(("menu-recent", i))
                                    .cursor_pointer()
                                    .px(px(11.0))
                                    .py(px(7.5))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.caption)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::OpenUserDatabase {
                                                path: p.clone(),
                                                create: false,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(vec_icon(
                                                IconName::Database,
                                                13.0,
                                                pal.jade_ok,
                                            ))
                                            .child(r.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child(format_warm_time(r.last_opened_ts)),
                                    )
                            }))
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_menu_row(
        &self,
        id: &'static str,
        icon: IconName,
        icon_color: Hsla,
        label: &'static str,
        highlighted: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(11.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .when(highlighted, |d| {
                d.bg(pal.accent_soft)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent)
            })
            .when(!highlighted, |d| {
                d.text_color(pal.ink_primary)
                    .hover(|s| s.bg(pal.surface_hover))
            })
            .flex()
            .items_center()
            .gap(px(9.0))
            .text_size(ts.caption)
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(vec_icon(icon, 14.0, icon_color))
            .child(label)
    }

    pub(crate) fn render_cell_note_overlay(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        col_name: String,
        full_val: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let copy_val = full_val.clone();
        div()
            .absolute()
            .right(px(28.0))
            .bottom(px(94.0))
            .w(px(396.0))
            .p(px(16.0))
            .rounded(px(13.0))
            .bg(pal.surface_elevated)
            .shadow(pal.popover_shadow())
            .border_1()
            .border_color(pal.border_strong)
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .child(format!("字段详阅 · {}", col_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("copy-cell-note")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(ts.micro)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_val.clone(),
                                        ));
                                        this.partner_whisper =
                                            Some("已复制该格完整内容。".into());
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::Copy, 11.5, pal.accent))
                                    .child("复制"),
                            )
                            .child(
                                div()
                                    .id("close-cell-note")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspected_cell = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.5, pal.ink_muted)),
                            ),
                    ),
            )
            .child(
                div()
                    .max_h(px(220.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(pal.surface_subtle)
                    .overflow_y_scrollbar()
                    .text_size(ts.body)
                    .text_color(pal.ink_primary)
                    .child(full_val),
            )
    }

    pub(crate) fn render_memory_close_stationery(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| !c.table_ref.is_external)
            .count();

        div()
            .id("close-confirm-layer")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000058))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(456.0))
                    .p(px(26.0))
                    .rounded(px(15.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(vec_icon(IconName::ShieldAlert, 19.0, pal.amber_warn))
                            .child(
                                div()
                                    .text_size(ts.title_md)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("内存工作台里还有 {} 张未落盘的数据表", count)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(ts.body)
                            .text_color(pal.ink_secondary)
                            .child("纯内存工作台在关闭后将 100% 物理清零，硬盘上绝不残留任何隐式文件或缓存碎片。"),
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("stay-btn")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(7.5))
                                    .rounded(px(8.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_confirm_open = false;
                                        cx.notify();
                                    }))
                                    .child("留下继续"),
                            )
                            .child(
                                div()
                                    .id("save-before-exit-btn")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(7.5))
                                    .rounded(px(8.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.pick_and_save_memory_db(true, win, cx);
                                    }))
                                    .child("存为用户库再离开…"),
                            )
                            .child(
                                div()
                                    .id("wipe-and-exit-btn")
                                    .cursor_pointer()
                                    .px(px(16.0))
                                    .py(px(7.5))
                                    .rounded(px(8.0))
                                    .bg(pal.cinnabar_danger)
                                    .text_color(gpui_kit::white())
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_click(cx.listener(|this, _, win, _cx| {
                                        *this.allow_immediate_close.lock() = true;
                                        let _ = this.kernel.lock().shutdown();
                                        win.remove_window();
                                    }))
                                    .child("彻底清空并退出"),
                            ),
                    ),
            )
    }
}
