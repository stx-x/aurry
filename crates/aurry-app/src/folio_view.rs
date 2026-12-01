use std::path::PathBuf;

use aurry_proto::{FolioTableCard, ThemePreference, WorkbenchAction};
use aurry_storage::cn_format::{format_cn_rows, format_warm_time, greeting_for_now};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_aurry_emblem, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    pub(crate) fn render_folio_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();

        let status_pill_text = if is_mem { "无痕内存" } else { "本地落盘" };
        let subtitle = if is_mem {
            if total_tables == 0 {
                "不驻留隐藏默认库 · 关闭软件即 100% 物理清零".to_string()
            } else {
                format!("共 {} 张表 · 纯内存运行 · 离开即清零", total_tables)
            }
        } else {
            let size_mb = self
                .snapshot
                .file_size_bytes
                .map(|b| format!("{:.2} MB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "已同步".into());
            format!("共 {} 张表 · {} · 自动安全落盘", total_tables, size_mb)
        };

        let show_schema_bar = self.snapshot.schemas.len() > 1
            || self
                .snapshot
                .schemas
                .iter()
                .any(|s| s.name != "main" || s.is_external);

        let visible_cards: Vec<FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| match &self.selected_schema_filter {
                None => true,
                Some((cat, sc)) => &c.table_ref.catalog == cat && &c.table_ref.schema == sc,
            })
            .cloned()
            .collect();

        div()
            .size_full()
            .overflow_y_scrollbar()
            .px(px(56.0))
            .pt(px(8.0))
            .pb(px(148.0))
            .flex()
            .flex_col()
            .gap(px(26.0))
            // 1. 顶部天际抬头带（左：器物级工作空间切换铭牌；右：撤回/外观/安全印章）
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .id("folio-db-plaque")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(7.5))
                                    .rounded(px(11.0))
                                    .bg(pal.surface)
                                    .shadow(pal.card_shadow())
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.border_color(pal.border_strong).bg(pal.surface_elevated))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.db_menu_open = !this.db_menu_open;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(8.5))
                                            .rounded_full()
                                            .when(is_mem, |d| {
                                                d.border_2().border_color(pal.amber_warn)
                                            })
                                            .when(!is_mem, |d| d.bg(pal.jade_ok)),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(db_title),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.5))
                                            .py(px(1.5))
                                            .rounded(px(5.0))
                                            .bg(if is_mem { pal.amber_soft } else { pal.jade_soft })
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_mem {
                                                pal.amber_warn
                                            } else {
                                                pal.jade_ok
                                            })
                                            .child(status_pill_text),
                                    )
                                    .child(vec_icon(IconName::ChevronDown, 14.0, pal.ink_muted)),
                            )
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child(subtitle),
                            )
                            .when(self.snapshot.can_restore_deleted, |el| {
                                el.child(
                                    div()
                                        .id("folio-restore-deleted-btn")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(8.0))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::RestoreLastDeletedTable,
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.partner_whisper =
                                                Some("已为你无损找回刚才移除的数据表。".into());
                                        }))
                                        .child(vec_icon(IconName::Undo2, 13.0, pal.accent))
                                        .child("找回刚移除的表"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .when(total_tables > 0 && is_mem, |el| {
                                el.child(
                                    div()
                                        .id("folio-quick-save-db")
                                        .cursor_pointer()
                                        .px(px(11.0))
                                        .py(px(6.0))
                                        .rounded(px(9.0))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border)
                                        .hover(|s| s.border_color(pal.accent_border).text_color(pal.accent))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_secondary)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.pick_and_save_memory_db(false, win, cx);
                                        }))
                                        .child(vec_icon(IconName::Save, 13.5, pal.ink_secondary))
                                        .child("存为用户库"),
                                )
                            })
                            .child(self.render_theme_toggle_btn(pal, cx))
                            .child(self.render_security_seal(pal, ts, cx)),
                    ),
            )
            // 2. 无框墨迹 Schema 分区索引带（多分区或有挂载参考库时自然显形）
            .when(show_schema_bar, |el| {
                let all_active = self.selected_schema_filter.is_none();
                let schema_tabs: Vec<AnyElement> = self
                    .snapshot
                    .schemas
                    .iter()
                    .enumerate()
                    .map(|(idx, sc)| {
                        let key = (sc.catalog.clone(), sc.name.clone());
                        let active = self.selected_schema_filter.as_ref() == Some(&key);
                        let is_ext = sc.is_external;
                        let title = sc.display_name();
                        let count = sc.table_count;
                        div()
                            .id(("schema-tab", idx))
                            .cursor_pointer()
                            .pb(px(7.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(active, |d| {
                                d.border_b_2()
                                    .border_color(pal.accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                            })
                            .when(!active, |d| {
                                d.text_color(pal.ink_muted)
                                    .hover(|s| s.text_color(pal.ink_primary))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_schema_filter = Some(key.clone());
                                cx.notify();
                            }))
                            .when(is_ext, |d| {
                                d.child(vec_icon(IconName::Link2, 12.5, pal.accent))
                            })
                            .child(title)
                            .child(
                                div()
                                    .px(px(5.5))
                                    .py(px(0.5))
                                    .rounded_full()
                                    .bg(if active {
                                        pal.accent_soft
                                    } else {
                                        pal.surface_subtle
                                    })
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(if active { pal.accent } else { pal.ink_muted })
                                    .child(count.to_string()),
                            )
                            .into_any_element()
                    })
                    .collect();

                el.child(
                    div()
                        .w_full()
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(26.0))
                        .child(
                            div()
                                .id("schema-tab-all")
                                .cursor_pointer()
                                .pb(px(7.0))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(all_active, |d| {
                                    d.border_b_2()
                                        .border_color(pal.accent)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                })
                                .when(!all_active, |d| {
                                    d.text_color(pal.ink_muted)
                                        .hover(|s| s.text_color(pal.ink_primary))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selected_schema_filter = None;
                                    cx.notify();
                                }))
                                .child("全部分区")
                                .child(
                                    div()
                                        .px(px(5.5))
                                        .py(px(0.5))
                                        .rounded_full()
                                        .bg(if all_active {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .font_features(tabular_nums())
                                        .text_size(ts.micro)
                                        .text_color(if all_active {
                                            pal.accent
                                        } else {
                                            pal.ink_muted
                                        })
                                        .child(total_tables.to_string()),
                                ),
                        )
                        .children(schema_tabs),
                )
            })
            // 3. 主体：空库殿堂级迎宾案台 vs 微缩真表剪影卡片矩阵
            .child(if total_tables == 0 {
                self.render_empty_welcome(pal, ts, window, cx)
                    .into_any_element()
            } else {
                let card_elements: Vec<AnyElement> = visible_cards
                    .into_iter()
                    .enumerate()
                    .map(|(idx, card)| {
                        self.render_folio_card(idx, card, pal, ts, cx)
                            .into_any_element()
                    })
                    .collect();
                div()
                    .pt(px(4.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(22.0))
                    .children(card_elements)
                    .into_any_element()
            })
    }

    fn render_empty_welcome(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .w_full()
            .pt(px(34.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(28.0))
            // 1. 品牌器物印记 + 时段问候语
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.0))
                    .child(render_aurry_emblem(pal))
                    .child(
                        div()
                            .pt(px(4.0))
                            .text_size(ts.hero_xl)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(greeting_for_now()),
                    )
                    .child(
                        div()
                            .text_size(ts.body)
                            .text_color(pal.ink_muted)
                            .child("纯内存无痕起笔，或开启本地持久化用户库 · 所见皆可对话与 SQL 直达"),
                    ),
            )
            // 2. 雕琢感主起笔案台卡片（584px）
            .child(
                div()
                    .w(px(584.0))
                    .p(px(18.0))
                    .rounded(px(16.0))
                    .bg(pal.surface)
                    .shadow(pal.card_shadow())
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // 上层：文件拖入温润凹槽
                    .child(
                        div()
                            .w_full()
                            .py(px(22.0))
                            .px(px(20.0))
                            .rounded(px(11.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.hairline)
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(36.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(
                                        IconName::FileSpreadsheet,
                                        18.0,
                                        pal.accent,
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("将表格或数据库文件拖入此处即可开卷审阅"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .children(
                                        ["Excel .xlsx", "CSV / TSV", "Parquet", "JSON", "DuckDB"]
                                            .into_iter()
                                            .map(|fmt| {
                                                div()
                                                    .px(px(7.5))
                                                    .py(px(2.0))
                                                    .rounded(px(5.0))
                                                    .bg(pal.surface)
                                                    .border_1()
                                                    .border_color(pal.hairline)
                                                    .font_family(mono_font_family())
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child(fmt)
                                            }),
                                    ),
                            ),
                    )
                    // 下层：三枚等宽器物动作砖块
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .gap(px(10.0))
                            .child(self.render_welcome_action_tile(
                                "welcome-open-db",
                                IconName::FolderOpen,
                                "打开本地用户库",
                                "续接持久化 .duckdb",
                                false,
                                pal,
                                ts,
                                cx,
                                |this, win, cx| this.pick_and_open_user_db(false, win, cx),
                            ))
                            .child(self.render_welcome_action_tile(
                                "welcome-new-db",
                                IconName::Database,
                                "新建用户数据库",
                                "显式路径持久落盘",
                                false,
                                pal,
                                ts,
                                cx,
                                |this, win, cx| this.pick_and_open_user_db(true, win, cx),
                            ))
                            .child(self.render_welcome_action_tile(
                                "welcome-seed-sample",
                                IconName::Sparkles,
                                "载入示例审计账册",
                                "1,280 行真表即刻体验",
                                true,
                                pal,
                                ts,
                                cx,
                                |this, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::SeedSampleAuditWorkspace,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.partner_whisper = Some(
                                        "已铺好 3 张中文审计示例表（纯内存运行，关闭即清零）。点开任意表卡片即可体验拼音排序、百万行滚动与修改预演。".into(),
                                    );
                                },
                            )),
                    ),
            )
            // 3. 最近使用过的用户库温润书签带
            .when(!recents.is_empty(), |el| {
                el.child(
                    div()
                        .w(px(584.0))
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        .child(
                            div()
                                .px(px(4.0))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_muted)
                                .child("最近开启的用户库"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(10.0))
                                .children(recents.into_iter().enumerate().map(|(i, item)| {
                                    let p: PathBuf = item.path.clone();
                                    let warm_ts = format_warm_time(item.last_opened_ts);
                                    div()
                                        .id(("recent-db-bookmark", i))
                                        .cursor_pointer()
                                        .px(px(14.0))
                                        .py(px(9.0))
                                        .rounded(px(10.0))
                                        .bg(pal.surface)
                                        .shadow(pal.card_shadow())
                                        .border_1()
                                        .border_color(pal.border)
                                        .hover(|s| {
                                            s.border_color(pal.accent_border)
                                                .shadow(pal.card_hover_shadow())
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(9.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::OpenUserDatabase {
                                                    path: p.clone(),
                                                    create: false,
                                                },
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(IconName::Database, 13.5, pal.jade_ok))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_primary)
                                                .child(item.name),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_muted)
                                                .child(warm_ts),
                                        )
                                })),
                        ),
                )
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_welcome_action_tile(
        &self,
        id: &'static str,
        icon: IconName,
        title: &'static str,
        subtitle: &'static str,
        accented: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .p(px(12.0))
            .rounded(px(11.0))
            .bg(if accented { pal.accent_soft } else { pal.surface })
            .border_1()
            .border_color(if accented {
                pal.accent_border
            } else {
                pal.border
            })
            .hover(|s| {
                s.border_color(pal.accent)
                    .bg(if accented { pal.accent_soft } else { pal.surface_subtle })
            })
            .flex()
            .flex_col()
            .gap(px(6.0))
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(vec_icon(
                        icon,
                        16.0,
                        if accented { pal.accent } else { pal.ink_secondary },
                    ))
                    .child(vec_icon(
                        IconName::ArrowRight,
                        12.5,
                        if accented { pal.accent } else { pal.ink_faint },
                    )),
            )
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if accented { pal.accent } else { pal.ink_primary })
                    .child(title),
            )
            .child(
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(subtitle),
            )
    }

    /// 册页表卡片：「上层 61% 精工账册缩略剪影 + 下层 39% 双行素雅铭牌」
    fn render_folio_card(
        &self,
        idx: usize,
        card: FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target_ref = card.table_ref.clone();
        let delete_ref = card.table_ref.clone();
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;

        let schema_note = if is_ext {
            format!("参考库 · {}", card.table_ref.catalog)
        } else if card.table_ref.schema == "main" {
            String::new()
        } else {
            card.table_ref.schema.clone()
        };

        let provenance_text = card.provenance.clone().unwrap_or(schema_note);
        let col_len = card.preview_headers.len().max(1);

        div()
            .id(("folio-card", idx))
            .cursor_pointer()
            .w(px(308.0))
            .h(px(208.0))
            .rounded(px(13.0))
            .bg(pal.surface)
            .shadow(pal.card_shadow())
            .border_1()
            .border_color(pal.border)
            .hover(|s| {
                s.border_color(pal.accent_border)
                    .shadow(pal.card_hover_shadow())
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focused_column = None;
                this.selection_anchor = None;
                this.selection_focus = None;
                this.apply_action(
                    WorkbenchAction::FocusTable {
                        table: target_ref.clone(),
                    },
                    "用户",
                    window,
                    cx,
                );
            }))
            // 上半部：微缩真表精工肌理窗（带列分隔尺线、行号与涉密柔化琥珀签）
            .child(
                div()
                    .h(px(124.0))
                    .w_full()
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    // 微缩表头
                    .child(
                        div()
                            .h(px(28.0))
                            .w_full()
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .w(px(24.0))
                                    .h_full()
                                    .border_r_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child("#"),
                            )
                            .children(card.preview_headers.iter().enumerate().map(|(c_i, h)| {
                                let is_num =
                                    card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec =
                                    card.preview_secret.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .h_full()
                                    .px(px(7.0))
                                    .when(c_i + 1 < col_len, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .when(is_num, |d| d.justify_end())
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_sec {
                                        pal.amber_warn
                                    } else {
                                        pal.ink_secondary
                                    })
                                    .child(h.clone())
                            })),
                    )
                    // 微缩数据行（最多 3 行）
                    .children(card.preview_rows.iter().enumerate().map(|(r_i, r)| {
                        div()
                            .h(px(28.0))
                            .w_full()
                            .border_b_1()
                            .border_color(pal.hairline)
                            .bg(if r_i % 2 == 0 {
                                pal.surface
                            } else {
                                pal.surface_subtle
                            })
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .w(px(24.0))
                                    .h_full()
                                    .border_r_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_features(tabular_nums())
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child((r_i + 1).to_string()),
                            )
                            .children(r.iter().enumerate().map(|(c_i, cell)| {
                                let is_num =
                                    card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                let is_sec =
                                    card.preview_secret.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .h_full()
                                    .px(px(7.0))
                                    .when(c_i + 1 < col_len, |d| {
                                        d.border_r_1().border_color(pal.hairline)
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .when(is_num, |d| d.justify_end().font_features(tabular_nums()))
                                    .child(if is_sec {
                                        div()
                                            .px(px(5.0))
                                            .py(px(0.5))
                                            .rounded(px(4.0))
                                            .bg(pal.amber_soft)
                                            .text_size(ts.micro)
                                            .text_color(pal.amber_warn)
                                            .child(cell.clone())
                                            .into_any_element()
                                    } else {
                                        div()
                                            .overflow_hidden()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .child(cell.clone())
                                            .into_any_element()
                                    })
                            }))
                    })),
            )
            // 下半部：两行素净底签 + 涉密锁印 + 软移除操作
            .child(
                div()
                    .flex_1()
                    .px(px(14.0))
                    .py(px(11.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(vec_icon(
                                        if is_view {
                                            IconName::Eye
                                        } else {
                                            IconName::Table2
                                        },
                                        14.5,
                                        if is_view { pal.accent } else { pal.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .overflow_hidden()
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(card.table_ref.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when(card.has_secret_columns, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.5))
                                                .rounded(px(5.0))
                                                .bg(pal.amber_soft)
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.amber_warn)
                                                .child(vec_icon(
                                                    IconName::LockKeyhole,
                                                    10.5,
                                                    pal.amber_warn,
                                                ))
                                                .child("涉密"),
                                        )
                                    })
                                    .when(!is_ext, |d| {
                                        d.child(
                                            div()
                                                .id(("card-del", idx))
                                                .cursor_pointer()
                                                .p(px(4.0))
                                                .rounded(px(5.0))
                                                .hover(|s| {
                                                    s.bg(pal.cinnabar_soft)
                                                        .text_color(pal.cinnabar_danger)
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    cx.stop_propagation();
                                                    let tname = delete_ref.name.clone();
                                                    this.apply_action(
                                                        WorkbenchAction::SoftDeleteTable {
                                                            table: delete_ref.clone(),
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                    this.partner_whisper = Some(format!(
                                                        "已移除《{}》；本会话内随时可点顶部「找回」或对我说「恢复」无损还原。",
                                                        tname
                                                    ));
                                                }))
                                                .child(vec_icon(
                                                    IconName::Trash,
                                                    12.5,
                                                    pal.ink_faint,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .flex_shrink_0()
                                    .child(format!(
                                        "{} · {} 列",
                                        format_cn_rows(card.row_count),
                                        card.column_count
                                    )),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_color(pal.ink_faint)
                                    .child(provenance_text),
                            ),
                    ),
            )
    }

    pub(crate) fn render_theme_toggle_btn(
        &self,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let next_theme = if pal.is_dark {
            ThemePreference::PaperLight
        } else {
            ThemePreference::ObsidianDark
        };
        let icon = if pal.is_dark {
            IconName::Sun
        } else {
            IconName::Moon
        };

        div()
            .id("quick-theme-toggle")
            .cursor_pointer()
            .size(px(30.0))
            .rounded(px(8.5))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .hover(|s| s.border_color(pal.border_strong).bg(pal.surface_hover))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(move |this, _, win, cx| {
                this.apply_action(WorkbenchAction::SetTheme(next_theme), "用户", win, cx);
            }))
            .child(vec_icon(icon, 14.0, pal.ink_secondary))
    }
}
