//! 空白工作区欢迎画布、Folio 顶栏与库表右键菜单公共原语（旧版全屏卡片墙已由 `table_sidebar.rs` 取代）

use std::path::PathBuf;

use aurry_proto::{ExportFormat, WorkbenchAction};
use aurry_storage::cn_format::{cn_date_weekday_label, format_warm_time, greeting_for_now};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ascii_pond::render_ambient_pond_entity;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 库表空间的极简中文顶栏
    pub(crate) fn render_folio_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();

        let telemetry_badge = if is_mem {
            format!("{} 张表 · 纯内存", total_tables)
        } else {
            let size_mb = self
                .snapshot
                .file_size_bytes
                .map(|b| format!("{:.2} MB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "本地库".into());
            format!("{} 张表 · {}", total_tables, size_mb)
        };

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(total_tables > 0, |el| {
                        el.child(self.render_sidebar_toggle_button(pal, cx))
                    })
                    // 数据库选择铭牌（点击统一唤起数据库切换/新建/打开/挂载面板）
                    .child(
                        div()
                            .id("folio-db-plaque")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(if self.db_menu_open {
                                pal.accent_border
                            } else {
                                pal.border_strong
                            })
                            .hover(|s| s.border_color(pal.accent_border).bg(pal.surface_hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.db_menu_open = !this.db_menu_open;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(6.5))
                                    .rounded_full()
                                    .bg(if is_mem { pal.accent } else { pal.jade_ok }),
                            )
                            .child(
                                div()
                                    .max_w(px(220.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(db_title),
                            )
                            .child(vec_icon(IconName::ChevronDown, 11.5, pal.ink_muted)),
                    )
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(telemetry_badge),
                        )
                    })
                    .when(self.snapshot.can_restore_deleted, |el| {
                        el.child(
                            div()
                                .id("folio-restore-deleted-btn")
                                .cursor_pointer()
                                .px(px(8.5))
                                .py(px(3.5))
                                .rounded(px(6.5))
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .hover(|s| s.bg(pal.surface_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::RestoreLastDeletedTable,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("已还原刚移除的数据表", cx);
                                }))
                                .child(vec_icon(IconName::Undo2, 11.5, pal.accent))
                                .child("还原表"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    // 导入药丸
                    .child(
                        div()
                            .id("folio-import-files-pill")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(pal.chip_tint())
                            .border_1()
                            .border_color(pal.accent_border)
                            .hover(|s| s.bg(pal.accent_soft).border_color(pal.accent))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.5))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent)
                            .tooltip(|window, cx| {
                                Tooltip::new("导入本地表格或文件夹（也支持直接拖拽至窗口）")
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowDownToLine, 12.5, pal.accent))
                            .child("导入"),
                    )
                    // 批量导出药丸
                    .when(total_tables > 0, |el| {
                        el.child(
                            div()
                                .id("folio-export-all-pill")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(10.0))
                                .rounded_full()
                                .border_1()
                                .bg(pal.jade_soft)
                                .border_color(pal.jade_ok.opacity(0.55))
                                .hover(|s| s.border_color(pal.jade_ok).opacity(0.92))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(4.5))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.jade_ok)
                                .tooltip(|window, cx| {
                                    Tooltip::new("批量导出工作台（支持多表筛选、预览与脱敏导出）")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.open_export_staging_stage(win, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpFromLine, 12.5, pal.jade_ok))
                                .child("批量导出"),
                        )
                    })
                    .when(total_tables > 0 && is_mem, |el| {
                        el.child(
                            div()
                                .id("folio-quick-save-db")
                                .cursor_pointer()
                                .h(px(26.0))
                                .px(px(12.0))
                                .rounded_full()
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border_strong)
                                .hover(|s| s.border_color(pal.accent_border).bg(pal.surface_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|window, cx| {
                                    Tooltip::new("存盘为本地用户库").build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.pick_and_save_memory_db(false, win, cx);
                                }))
                                .child(vec_icon(IconName::Save, 13.0, pal.ink_primary)),
                        )
                    })
                    .child(div().w(px(1.0)).h(px(14.0)).bg(pal.border))
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    pub(crate) fn render_folio_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.snapshot.folio_cards.is_empty() {
            self.render_empty_entry_canvas(pal, ts, window, cx)
                .into_any_element()
        } else {
            self.render_sidebar_landing_canvas(pal, ts, cx)
                .into_any_element()
        }
    }

    pub(crate) fn open_table_from_folio(
        &mut self,
        table_ref: aurry_proto::TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet.selection_anchor = None;
        self.sheet.selection_focus = None;
        self.sheet.column_profile = None;
        self.sheet.open_filter_column = None;
        self.apply_action(
            WorkbenchAction::FocusTable { table: table_ref },
            "用户",
            window,
            cx,
        );
    }

    pub(crate) fn build_table_context_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        view_entity: Entity<Self>,
        ctx_ref: aurry_proto::TableRef,
        is_ext: bool,
        _win: &mut Window,
        _cx: &mut App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let v1 = view_entity.clone();
        let r1 = ctx_ref.clone();
        let v2 = view_entity.clone();
        let r2 = ctx_ref.clone();
        let v3 = view_entity.clone();
        let r3 = ctx_ref.clone();
        let v_exp_xlsx = view_entity.clone();
        let r_exp_xlsx = ctx_ref.clone();
        let v_exp_csv = view_entity.clone();
        let r_exp_csv = ctx_ref.clone();
        let v4 = view_entity.clone();
        let r4 = ctx_ref.clone();

        let m = menu
            .item(
                PopupMenuItem::new("打开数据表")
                    .icon(IconName::Table2)
                    .on_click(move |_, win, cx| {
                        let tbl = r1.clone();
                        v1.update(cx, |this, cx| {
                            this.open_table_from_folio(tbl, win, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("打开并展开 SQL 编辑器")
                    .icon(IconName::CodeXml)
                    .on_click(move |_, win, cx| {
                        let tbl = r2.clone();
                        v2.update(cx, |this, cx| {
                            this.sheet.sql_pane_open = true;
                            this.open_table_from_folio(tbl, win, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("复制表名")
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        let name = r3.name.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                        v3.update(cx, |this, cx| {
                            this.show_ephemeral_toast(format!("已复制表名「{}」", name), cx);
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("导出为 Excel (.xlsx)")
                    .icon(IconName::FileSpreadsheet)
                    .on_click(move |_, win, cx| {
                        let sql = format!("SELECT * FROM {}", r_exp_xlsx.qualified_sql());
                        let stem = r_exp_xlsx.name.clone();
                        v_exp_xlsx.update(cx, |this, cx| {
                            this.pick_and_export_query(
                                sql,
                                stem,
                                ExportFormat::Xlsx,
                                false,
                                win,
                                cx,
                            );
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("导出为 CSV (.csv)")
                    .icon(IconName::FileText)
                    .on_click(move |_, win, cx| {
                        let sql = format!("SELECT * FROM {}", r_exp_csv.qualified_sql());
                        let stem = r_exp_csv.name.clone();
                        v_exp_csv.update(cx, |this, cx| {
                            this.pick_and_export_query(
                                sql,
                                stem,
                                ExportFormat::Csv,
                                false,
                                win,
                                cx,
                            );
                        });
                    }),
            );

        if !is_ext {
            m.separator().item(
                PopupMenuItem::new("移除此表")
                    .icon(IconName::Trash)
                    .danger()
                    .on_click(move |_, win, cx| {
                        let tbl = r4.clone();
                        v4.update(cx, |this, cx| {
                            this.apply_action(
                                WorkbenchAction::SoftDeleteTable { table: tbl },
                                "用户",
                                win,
                                cx,
                            );
                        });
                    }),
            )
        } else {
            m
        }
    }

    /// 鲜活克制的空白入场画布：随时间流转的中文问候 + 动态 ASCII 锦鲤池塘（轻点水面可投喂）
    fn render_empty_entry_canvas(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recents = self.snapshot.recent_user_dbs.clone();
        let pond_on = self.snapshot.settings.ambient_pond_enabled;
        let greeting = greeting_for_now();
        let date_label = cn_date_weekday_label();
        let ret_len = px(20.0);

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .when(pond_on, |el| {
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.56,
                    cx,
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.snapshot.settings.ambient_pond_enabled {
                        let x = f32::from(ev.position.x);
                        let y = (f32::from(ev.position.y) - 42.0).max(0.0);
                        this.pond.lock().feed_at(x, y);
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(26.0))
                    .left(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .top(px(26.0))
                    .right(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(92.0))
                    .left(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(92.0))
                    .right(px(30.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .size_full()
                    .pb(px(96.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(700.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(26.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_muted)
                                            .child(date_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(36.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(greeting),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(self.render_entry_command_btn(
                                        "entry-import-files",
                                        IconName::ArrowDownToLine,
                                        "导入表格",
                                        "Excel / WPS .et / CSV",
                                        true,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_import_files(win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-open-db",
                                        IconName::FolderOpen,
                                        "打开数据库",
                                        "选择本地 .duckdb",
                                        false,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_open_user_db(false, win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-new-db",
                                        IconName::DatabasePlus,
                                        "新建数据库",
                                        "创建持久工作库",
                                        false,
                                        pal,
                                        ts,
                                        cx,
                                        |this, win, cx| this.pick_and_open_user_db(true, win, cx),
                                    ))
                                    .child(self.render_entry_command_btn(
                                        "entry-demo-data",
                                        IconName::Sparkles,
                                        "示例数据",
                                        "3 张表 · 1.28 万行",
                                        false,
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
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child("拖入 Excel / CSV / Parquet / JSON / ZIP 或 .duckdb 至此即可直接展开"),
                                    )
                                    .child(
                                        div()
                                            .id("entry-paste-table")
                                            .cursor_pointer()
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded_full()
                                            .bg(pal.surface_subtle)
                                            .border_1()
                                            .border_color(pal.border)
                                            .hover(|s| {
                                                s.border_color(pal.accent_border)
                                                    .text_color(pal.accent)
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(4.5))
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.import_from_clipboard(win, cx);
                                            }))
                                            .child(vec_icon(
                                                IconName::ClipboardPaste,
                                                11.0,
                                                pal.accent,
                                            ))
                                            .child("粘贴剪贴板建表"),
                                    ),
                            )
                            .when(!recents.is_empty(), |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .pt(px(6.0))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(div().flex_1().h(px(1.0)).bg(pal.hairline))
                                                .child(
                                                    div()
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_faint)
                                                        .child("最近打开的数据库"),
                                                )
                                                .child(div().flex_1().h(px(1.0)).bg(pal.hairline)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .justify_center()
                                                .gap(px(8.0))
                                                .children(recents.into_iter().enumerate().map(
                                                    |(i, item)| {
                                                        let p: PathBuf = item.path.clone();
                                                        let warm_ts =
                                                            format_warm_time(item.last_opened_ts);
                                                        div()
                                                            .id(("recent-db-bookmark", i))
                                                            .cursor_pointer()
                                                            .px(px(12.0))
                                                            .py(px(7.0))
                                                            .rounded(px(8.0))
                                                            .bg(pal.glass_hud)
                                                            .border_1()
                                                            .border_color(pal.border)
                                                            .hover(|s| {
                                                                s.border_color(pal.accent_border)
                                                                    .bg(pal.surface_hover)
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.apply_action(
                                                                        WorkbenchAction::OpenUserDatabase {
                                                                            path: p.clone(),
                                                                            create: false,
                                                                        },
                                                                        "用户",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Database,
                                                                12.5,
                                                                pal.jade_ok,
                                                            ))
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
                                                                    .text_color(pal.ink_faint)
                                                                    .child(warm_ts),
                                                            )
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_entry_command_btn(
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
            .px(px(16.0))
            .py(px(14.0))
            .rounded(px(11.0))
            .bg(if accented {
                pal.accent_soft
            } else {
                pal.glass_hud
            })
            .shadow(pal.card_shadow())
            .border_1()
            .border_color(if accented {
                pal.accent_border
            } else {
                pal.border
            })
            .hover(|s| {
                s.border_color(pal.accent)
                    .shadow(pal.card_hover_shadow())
                    .bg(if accented {
                        pal.accent_soft
                    } else {
                        pal.surface_hover
                    })
            })
            .flex()
            .flex_col()
            .gap(px(9.0))
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(vec_icon(
                        icon,
                        16.5,
                        if accented {
                            pal.accent
                        } else {
                            pal.ink_secondary
                        },
                    ))
                    .child(vec_icon(
                        IconName::ArrowUpRight,
                        13.0,
                        if accented { pal.accent } else { pal.ink_faint },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if accented {
                                pal.accent
                            } else {
                                pal.ink_primary
                            })
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(subtitle),
                    ),
            )
    }
}
