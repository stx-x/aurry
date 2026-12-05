//! TablePlus 风格左侧库表与展开列侧边栏（支持拼音与列名双检索、表前 `>` 展开全部列、拖拽调宽与右键菜单）

use std::collections::{BTreeMap, HashMap, HashSet};

use aurry_proto::{
    FolioTableCard, SensitivityLevel, SheetColumn, SpatialStage, TableRef, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_table_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::control_view::SecuritySubTab;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, ControlSection};

pub(crate) const SIDEBAR_DEFAULT_WIDTH: f32 = 240.0;
pub(crate) const SIDEBAR_MIN_WIDTH: f32 = 176.0;
pub(crate) const SIDEBAR_MAX_WIDTH: f32 = 380.0;

/// 左侧 TablePlus 风格库表与列导航状态（收口在 `SheetDomainState` 中，零顶层字段膨胀）
pub(crate) struct TableSidebarState {
    pub(crate) open: bool,
    pub(crate) width: f32,
    pub(crate) resizing: Option<(f32, f32)>,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) scroll_handle: ScrollHandle,
    pub(crate) collapsed_schemas: HashSet<String>,
    pub(crate) expanded_tables: HashSet<TableRef>,
    pub(crate) columns_cache: HashMap<TableRef, Vec<SheetColumn>>,
    pub(crate) loading_tables: HashSet<TableRef>,
    pub(crate) renaming_table: Option<TableRef>,
    pub(crate) rename_input: Entity<InputState>,
    pub(crate) pending_focus_column: Option<(TableRef, String)>,
    pub(crate) cached_db_key: String,
}

impl TableSidebarState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<AurryWorkspace>) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索表名或列名…"));
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入新表名"));
        cx.subscribe_in(&search_input, window, |_this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&rename_input, window, |this, _, ev: &InputEvent, win, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_sidebar_table_rename(win, cx);
            }
        })
        .detach();
        Self {
            open: true,
            width: SIDEBAR_DEFAULT_WIDTH,
            resizing: None,
            search_input,
            scroll_handle: ScrollHandle::new(),
            collapsed_schemas: HashSet::new(),
            expanded_tables: HashSet::new(),
            columns_cache: HashMap::new(),
            loading_tables: HashSet::new(),
            renaming_table: None,
            rename_input,
            pending_focus_column: None,
            cached_db_key: String::new(),
        }
    }
}

type SidebarSchemaRow = (FolioTableCard, Option<Vec<SheetColumn>>);

impl AurryWorkspace {
    /// 当前是否显示 TablePlus 左侧边栏（在 Folio 与 Sheet 且已有数据表时常驻可折叠）
    pub(crate) fn should_show_table_sidebar(&self) -> bool {
        self.sheet.sidebar.open
            && !self.snapshot.folio_cards.is_empty()
            && matches!(self.snapshot.stage, SpatialStage::Sheet | SpatialStage::Folio)
    }

    pub(crate) fn toggle_table_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sheet.sidebar.open = !self.sheet.sidebar.open;
        cx.notify();
    }

    /// 获取某张表当前可用的列列表（优先完整缓存 / 当前 Sheet 页列 / 预览列回退）
    fn sidebar_columns_for(&self, card: &FolioTableCard) -> Vec<SheetColumn> {
        if let Some(cols) = self.sheet.sidebar.columns_cache.get(&card.table_ref) {
            return cols.clone();
        }
        if self.snapshot.focused_table.as_ref() == Some(&card.table_ref)
            && let Some(ref page) = self.snapshot.sheet_page
            && !page.columns.is_empty()
        {
            return page.columns.clone();
        }
        card.preview_headers
            .iter()
            .enumerate()
            .map(|(i, name)| SheetColumn {
                name: name.clone(),
                data_type: card
                    .preview_types
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| "VARCHAR".to_string()),
                is_numeric: card.preview_numeric.get(i).copied().unwrap_or(false),
                sensitivity: if card.preview_secret.get(i).copied().unwrap_or(false) {
                    SensitivityLevel::Secret
                } else {
                    SensitivityLevel::Public
                },
            })
            .collect()
    }

    /// 点击表前 `>` / `⌄` 箭头展开或收起该表的全部列（异步从内核拉取全量列结构，不截断前 6 列）
    pub(crate) fn toggle_sidebar_table_expand(
        &mut self,
        table: TableRef,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.sidebar.expanded_tables.contains(&table) {
            self.sheet.sidebar.expanded_tables.remove(&table);
            cx.notify();
            return;
        }
        self.sheet.sidebar.expanded_tables.insert(table.clone());
        // 若当前打开的 Sheet 正好是这张表，直接秒填充全量列
        if self.snapshot.focused_table.as_ref() == Some(&table)
            && let Some(ref page) = self.snapshot.sheet_page
            && !page.columns.is_empty()
        {
            self.sheet
                .sidebar
                .columns_cache
                .insert(table.clone(), page.columns.clone());
            cx.notify();
            return;
        }
        self.ensure_sidebar_table_columns_loaded(table, cx);
        cx.notify();
    }

    fn ensure_sidebar_table_columns_loaded(
        &mut self,
        table: TableRef,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.sidebar.columns_cache.contains_key(&table)
            || self.sheet.sidebar.loading_tables.contains(&table)
        {
            return;
        }
        self.sheet.sidebar.loading_tables.insert(table.clone());
        let kernel = self.kernel.clone();
        let lookup_name = if table.schema == "main" {
            table.name.clone()
        } else {
            format!("{}.{}", table.schema, table.name)
        };
        let target = table.clone();
        cx.spawn(async move |this, cx| {
            let res = kernel
                .call(move |k| k.list_table_columns_full(&lookup_name))
                .await
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.sheet.sidebar.loading_tables.remove(&target);
                if let Ok((_, cols)) = res {
                    this.sheet.sidebar.columns_cache.insert(target, cols);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 切换库/表后：自动清理过期缓存、写入当前表完整列、响应列跳转，并在有表且停留在 Folio 时直达工作台
    pub(crate) fn sync_sidebar_after_snapshot(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur_db_key = self.snapshot.workspace_kind.display_title();
        if self.sheet.sidebar.cached_db_key != cur_db_key {
            self.sheet.sidebar.cached_db_key = cur_db_key;
            self.sheet.sidebar.columns_cache.clear();
            self.sheet.sidebar.expanded_tables.clear();
            self.sheet.sidebar.loading_tables.clear();
            self.sheet.sidebar.renaming_table = None;
        }
        // 移除已被删除或重命名的过期缓存表
        let alive: HashSet<TableRef> = self
            .snapshot
            .folio_cards
            .iter()
            .map(|c| c.table_ref.clone())
            .collect();
        self.sheet
            .sidebar
            .columns_cache
            .retain(|k, _| alive.contains(k));
        self.sheet
            .sidebar
            .expanded_tables
            .retain(|k| alive.contains(k));

        if let (Some(tbl), Some(page)) =
            (self.snapshot.focused_table.clone(), self.snapshot.sheet_page.as_ref())
            && !page.columns.is_empty()
        {
            self.sheet
                .sidebar
                .columns_cache
                .insert(tbl.clone(), page.columns.clone());
            if let Some((pending_tbl, col_name)) = self.sheet.sidebar.pending_focus_column.clone()
                && pending_tbl == tbl
            {
                self.sheet.sidebar.pending_focus_column = None;
                self.jump_to_first_matching_column(&col_name, cx);
            }
        }

        // 有表且停留在 Folio 时自动打开当前聚焦表或首表，避免停在空荡过渡页
        if self.snapshot.stage == SpatialStage::Folio && !self.snapshot.folio_cards.is_empty() {
            let target = self
                .snapshot
                .focused_table
                .clone()
                .filter(|t| alive.contains(t))
                .or_else(|| {
                    self.snapshot
                        .folio_cards
                        .first()
                        .map(|c| c.table_ref.clone())
                });
            if let Some(tbl) = target {
                self.open_table_from_folio(tbl, window, cx);
            }
        }
    }

    pub(crate) fn begin_sidebar_table_rename(
        &mut self,
        table: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = table.name.clone();
        self.sheet.sidebar.renaming_table = Some(table);
        self.sheet.sidebar.rename_input.update(cx, |st, cx| {
            st.set_value(initial, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn commit_sidebar_table_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.sheet.sidebar.renaming_table.take() else {
            return;
        };
        let next = self
            .sheet
            .sidebar
            .rename_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if !next.is_empty() && next != target.name {
            self.apply_action(
                WorkbenchAction::RenameTable {
                    table: target,
                    new_name: next,
                },
                "用户",
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn focus_column_from_sidebar(
        &mut self,
        table: TableRef,
        col_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.stage == SpatialStage::Sheet
            && self.snapshot.focused_table.as_ref() == Some(&table)
        {
            self.jump_to_first_matching_column(&col_name, cx);
        } else {
            self.sheet.sidebar.pending_focus_column = Some((table.clone(), col_name));
            self.open_table_from_folio(table, window, cx);
        }
    }

    pub(crate) fn insert_identifier_into_code_editor(
        &mut self,
        snippet: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet.sql_pane_open = true;
        if self.snapshot.stage != SpatialStage::Sheet
            && let Some(first) = self.snapshot.folio_cards.first().map(|c| c.table_ref.clone())
        {
            self.open_table_from_folio(first, window, cx);
        }
        self.sheet.sql_editor.update(cx, |ed, cx| {
            ed.focus(window, cx);
            ed.insert(snippet, window, cx);
        });
        cx.notify();
    }

    /// 渲染 TablePlus 风格极简顶栏左侧侧边栏开关按钮（供 Sheet 与 Folio 顶栏复用）
    pub(crate) fn render_sidebar_toggle_button(
        &self,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open = self.sheet.sidebar.open;
        div()
            .id("titlebar-sidebar-toggle")
            .cursor_pointer()
            .flex_shrink_0()
            .size(px(26.0))
            .rounded(px(6.5))
            .border_1()
            .when(open, |d| {
                d.bg(pal.surface_subtle).border_color(pal.border_strong)
            })
            .when(!open, |d| {
                d.border_color(gpui_kit::transparent_black())
                    .hover(|s| s.bg(pal.surface_hover).border_color(pal.border))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |window, cx| {
                Tooltip::new(if open {
                    "收起左侧库表栏 (⌘\\)"
                } else {
                    "展开左侧库表栏 (⌘\\)"
                })
                .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_table_sidebar(cx);
            }))
            .child(vec_icon(
                IconName::PanelLeft,
                13.5,
                if open { pal.ink_primary } else { pal.ink_muted },
            ))
    }

    fn render_sidebar_column_row(
        &self,
        table: &TableRef,
        col: &SheetColumn,
        row_idx: usize,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_focused_col = self.snapshot.focused_table.as_ref() == Some(table)
            && self.sheet.focused_sheet_column.as_deref() == Some(col.name.as_str());
        let is_secret = col.sensitivity == SensitivityLevel::Secret;
        let glyph = if col.is_numeric {
            "#"
        } else if col.is_temporal() {
            "◷"
        } else {
            "Aa"
        };
        let badge = col.short_type_badge();
        let tip = SharedString::from(format!(
            "{} · {} ({}) · 单击定位列 / ⌘+单击插入SQL / 右键操作",
            col.name,
            col.data_type,
            col.sensitivity.label_cn()
        ));

        let tbl_click = table.clone();
        let cname_click = col.name.clone();
        let view_ent = cx.entity().clone();
        let tbl_ctx = table.clone();
        let cname_ctx = col.name.clone();
        let id_str = SharedString::from(format!(
            "sb-col-{}-{}-{}-{}",
            table.schema, table.name, col.name, row_idx
        ));

        div()
            .id(id_str)
            .w_full()
            .h(px(23.0))
            .pl(px(6.0))
            .pr(px(8.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.0))
            .when(is_focused_col, |d| {
                d.bg(pal.accent_soft).text_color(pal.accent)
            })
            .when(!is_focused_col, |d| {
                d.text_color(pal.ink_secondary)
                    .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
            })
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &ClickEvent, win, cx| {
                if ev.modifiers().platform || ev.modifiers().control {
                    let quoted = format!("\"{}\"", cname_click.replace('"', "\"\""));
                    this.insert_identifier_into_code_editor(quoted, win, cx);
                } else {
                    this.focus_column_from_sidebar(
                        tbl_click.clone(),
                        cname_click.clone(),
                        win,
                        cx,
                    );
                }
            }))
            .context_menu(move |menu, _, _| {
                let v1 = view_ent.clone();
                let v2 = view_ent.clone();
                let v3 = view_ent.clone();
                let v4 = view_ent.clone();
                let v5 = view_ent.clone();
                let v6 = view_ent.clone();
                let t1 = tbl_ctx.clone();
                let t4 = tbl_ctx.clone();
                let t5 = tbl_ctx.clone();
                let t6 = tbl_ctx.clone();
                let c1 = cname_ctx.clone();
                let c2 = cname_ctx.clone();
                let c3 = cname_ctx.clone();
                let c4 = cname_ctx.clone();
                let c5 = cname_ctx.clone();
                let c6 = cname_ctx.clone();

                menu.item(
                    PopupMenuItem::new("定位到此列")
                        .icon(IconName::Table2)
                        .on_click(move |_, win, cx| {
                            v1.update(cx, |this, cx| {
                                this.focus_column_from_sidebar(t1.clone(), c1.clone(), win, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("插入列名到 SQL")
                        .icon(IconName::CodeXml)
                        .on_click(move |_, win, cx| {
                            let quoted = format!("\"{}\"", c2.replace('"', "\"\""));
                            v2.update(cx, |this, cx| {
                                this.insert_identifier_into_code_editor(quoted, win, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("复制列名")
                        .icon(IconName::Copy)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(c3.clone()));
                            v3.update(cx, |this, cx| {
                                this.show_ephemeral_toast(format!("已复制列名「{}」", c3), cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("按此列升序")
                        .icon(IconName::ArrowUp)
                        .on_click(move |_, win, cx| {
                            v4.update(cx, |this, cx| {
                                if this.snapshot.focused_table.as_ref() != Some(&t4) {
                                    this.open_table_from_folio(t4.clone(), win, cx);
                                }
                                this.apply_action(
                                    WorkbenchAction::SortByColumn {
                                        column: c4.clone(),
                                        descending: false,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("按此列降序")
                        .icon(IconName::ArrowDown)
                        .on_click(move |_, win, cx| {
                            v5.update(cx, |this, cx| {
                                if this.snapshot.focused_table.as_ref() != Some(&t5) {
                                    this.open_table_from_folio(t5.clone(), win, cx);
                                }
                                this.apply_action(
                                    WorkbenchAction::SortByColumn {
                                        column: c5.clone(),
                                        descending: true,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("查看列分布画像")
                        .icon(IconName::ChartBar)
                        .on_click(move |_, win, cx| {
                            v6.update(cx, |this, cx| {
                                if this.snapshot.focused_table.as_ref() != Some(&t6) {
                                    this.open_table_from_folio(t6.clone(), win, cx);
                                }
                                this.request_column_profile(c6.clone(), cx);
                            });
                        }),
                )
            })
            .child(
                div()
                    .w(px(16.0))
                    .flex_shrink_0()
                    .text_center()
                    .font_family(mono_font_family())
                    .text_size(px(10.0))
                    .text_color(pal.ink_faint)
                    .child(glyph),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.5))
                    .when(is_focused_col, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(col.name.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(pal.ink_faint)
                    .child(badge),
            )
            .when(is_secret, |d| {
                d.child(vec_icon(IconName::LockKeyhole, 10.0, pal.amber_warn))
            })
            .into_any_element()
    }

    fn render_sidebar_table_branch(
        &self,
        card: &FolioTableCard,
        forced_cols: Option<&[SheetColumn]>,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tref = card.table_ref.clone();
        let is_active = self.snapshot.stage == SpatialStage::Sheet
            && self.snapshot.focused_table.as_ref() == Some(&tref);
        let is_expanded =
            forced_cols.is_some() || self.sheet.sidebar.expanded_tables.contains(&tref);
        let is_loading = self.sheet.sidebar.loading_tables.contains(&tref);
        let is_view = tref.is_view;
        let is_ext = tref.is_external;

        // 内联重命名态
        if self.sheet.sidebar.renaming_table.as_ref() == Some(&tref) {
            return div()
                .id(SharedString::from(format!(
                    "sb-rename-{}-{}",
                    tref.schema, tref.name
                )))
                .h(px(26.0))
                .px(px(6.0))
                .rounded(px(6.0))
                .bg(pal.surface_hover)
                .border_1()
                .border_color(pal.accent_border)
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(vec_icon(IconName::Table2, 13.0, pal.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.sheet.sidebar.rename_input).xsmall()),
                )
                .into_any_element();
        }

        let tip = SharedString::from(format!(
            "{}  ({} · {} 列 · 点击左侧箭头展开全部列)",
            tref.name,
            format_cn_table_rows(card.row_count, is_view),
            card.column_count
        ));

        let tref_open = tref.clone();
        let tref_exp = tref.clone();
        let tref_ctx = tref.clone();
        let view_ent = cx.entity().clone();
        let row_id = SharedString::from(format!(
            "sb-tbl-{}-{}-{}",
            tref.catalog, tref.schema, tref.name
        ));
        let exp_id = SharedString::from(format!(
            "sb-exp-{}-{}-{}",
            tref.catalog, tref.schema, tref.name
        ));

        let header_row = div()
            .id(row_id)
            .w_full()
            .h(px(26.0))
            .pl(px(4.0))
            .pr(px(8.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(4.5))
            .when(is_active, |d| {
                d.bg(pal.accent_soft).text_color(pal.ink_primary)
            })
            .when(!is_active, |d| {
                d.text_color(pal.ink_secondary)
                    .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
            })
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, win, cx| {
                this.open_table_from_folio(tref_open.clone(), win, cx);
            }))
            .context_menu(move |menu, win, cx| {
                let v_exp = view_ent.clone();
                let t_exp = tref_ctx.clone();
                let v_ren = view_ent.clone();
                let t_ren = tref_ctx.clone();
                let v_sql = view_ent.clone();
                let t_sql = tref_ctx.clone();
                let m = menu
                    .item(
                        PopupMenuItem::new(if is_expanded {
                            "收起表字段列"
                        } else {
                            "展开表字段列"
                        })
                        .icon(if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .on_click(move |_, _, cx| {
                            v_exp.update(cx, |this, cx| {
                                this.toggle_sidebar_table_expand(t_exp.clone(), cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new("插入表名到 SQL")
                            .icon(IconName::CodeXml)
                            .on_click(move |_, win, cx| {
                                let sql_ref = t_sql.qualified_sql();
                                v_sql.update(cx, |this, cx| {
                                    this.insert_identifier_into_code_editor(sql_ref, win, cx);
                                });
                            }),
                    );
                let m = if !is_ext && !is_view {
                    m.item(
                        PopupMenuItem::new("重命名表")
                            .icon(IconName::Pencil)
                            .on_click(move |_, win, cx| {
                                v_ren.update(cx, |this, cx| {
                                    this.begin_sidebar_table_rename(t_ren.clone(), win, cx);
                                });
                            }),
                    )
                } else {
                    m
                };
                Self::build_table_context_menu(
                    m.separator(),
                    view_ent.clone(),
                    tref_ctx.clone(),
                    is_ext,
                    win,
                    cx,
                )
            })
            // 独立可点击 `>` / `⌄` 展开列箭头
            .child(
                div()
                    .id(exp_id)
                    .size(px(18.0))
                    .flex_shrink_0()
                    .rounded(px(4.0))
                    .hover(|s| s.bg(pal.border))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_sidebar_table_expand(tref_exp.clone(), cx);
                    }))
                    .child(vec_icon(
                        if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        },
                        10.5,
                        pal.ink_muted,
                    )),
            )
            .child(vec_icon(
                if is_view {
                    IconName::Eye
                } else {
                    IconName::Table2
                },
                13.0,
                if is_active {
                    pal.accent
                } else if is_view {
                    pal.pulse
                } else {
                    pal.accent.opacity(0.78)
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(12.5))
                    .when(is_active, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(tref.name.clone()),
            )
            .when(card.has_secret_columns, |d| {
                d.child(vec_icon(
                    IconName::LockKeyhole,
                    10.5,
                    pal.amber_warn.opacity(0.85),
                ))
            });

        let cols_to_show: Option<Vec<SheetColumn>> = if let Some(filtered) = forced_cols {
            Some(filtered.to_vec())
        } else if is_expanded {
            Some(self.sidebar_columns_for(card))
        } else {
            None
        };

        div()
            .flex()
            .flex_col()
            .child(header_row)
            .when_some(cols_to_show, |d, cols| {
                d.child(
                    div()
                        .ml(px(13.0))
                        .pl(px(6.0))
                        .py(px(1.5))
                        .border_l_1()
                        .border_color(pal.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .when(is_loading && cols.is_empty(), |c| {
                            c.child(
                                div()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child("读取列结构…"),
                            )
                        })
                        .children(cols.iter().enumerate().map(|(ci, col)| {
                            self.render_sidebar_column_row(&tref, col, ci, pal, cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// 渲染 TablePlus 风格左侧库表侧边栏 + 右缘 1px 拖拽调宽细线
    pub(crate) fn render_table_sidebar_pane(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = self
            .sheet
            .sidebar
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        // 分组并同时支持表名、拼音与列名搜索
        let mut grouped: BTreeMap<String, Vec<SidebarSchemaRow>> = BTreeMap::new();
        for card in &self.snapshot.folio_cards {
            let group_label = if card.table_ref.is_external {
                format!("外部 · {}", card.table_ref.catalog)
            } else if card.table_ref.schema == "main" {
                "默认分区".to_string()
            } else {
                card.table_ref.schema.clone()
            };

            if query.is_empty() {
                grouped
                    .entry(group_label)
                    .or_default()
                    .push((card.clone(), None));
                continue;
            }

            let table_match = matches_pinyin_text(&card.table_ref.name, &query)
                || matches_pinyin_text(&group_label, &query);
            let cols = self.sidebar_columns_for(card);
            let col_matches: Vec<SheetColumn> = cols
                .into_iter()
                .filter(|c| matches_pinyin_text(&c.name, &query))
                .collect();

            if table_match || !col_matches.is_empty() {
                let forced = if !col_matches.is_empty() && !table_match {
                    Some(col_matches)
                } else {
                    None
                };
                grouped
                    .entry(group_label)
                    .or_default()
                    .push((card.clone(), forced));
            }
        }

        let total_tables = self.snapshot.folio_cards.len();
        let can_restore = self.snapshot.can_restore_deleted;
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let db_title = self.snapshot.workspace_kind.display_title();
        let db_open = self.db_menu_open;
        let sidebar_w = self.sheet.sidebar.width;

        div()
            .flex()
            .h_full()
            .flex_shrink_0()
            // 左侧边栏主体
            .child(
                div()
                    .id("aurry-table-sidebar")
                    .w(px(sidebar_w))
                    .h_full()
                    .flex_shrink_0()
                    .bg(pal.surface)
                    .border_r_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    // 顶部一体化数据库切换头（点击直接唤起数据库切换/新建/挂载面板）
                    .child(
                        div()
                            .h(px(34.0))
                            .flex_shrink_0()
                            .px(px(8.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("sb-db-switcher-btn")
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(24.0))
                                    .px(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .when(db_open, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                    })
                                    .when(!db_open, |d| d.hover(|s| s.bg(pal.surface_hover)))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .tooltip(|w, cx| {
                                        Tooltip::new("切换数据库 / 新建 / 打开本地库 / 挂载协同库")
                                            .build(w, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.db_menu_open = !this.db_menu_open;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(if is_mem { pal.accent } else { pal.jade_ok }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(db_title),
                                    )
                                    .child(vec_icon(IconName::ChevronDown, 11.0, pal.ink_muted)),
                            )
                            .when(is_mem && total_tables > 0, |row| {
                                row.child(
                                    div()
                                        .id("sb-quick-save-db")
                                        .cursor_pointer()
                                        .size(px(22.0))
                                        .flex_shrink_0()
                                        .rounded(px(5.0))
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(|w, cx| {
                                            Tooltip::new("将当前内存库落盘保存为 .duckdb")
                                                .build(w, cx)
                                        })
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.pick_and_save_memory_db(false, win, cx);
                                        }))
                                        .child(vec_icon(IconName::Save, 12.0, pal.ink_secondary)),
                                )
                            }),
                    )
                    // 极简凹槽搜索框（表名/拼音/列名一体化过滤）
                    .child(
                        div()
                            .h(px(36.0))
                            .flex_shrink_0()
                            .px(px(8.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .w_full()
                                    .h(px(25.0))
                                    .px(px(7.0))
                                    .rounded(px(6.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(vec_icon(IconName::Search, 12.0, pal.ink_muted))
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.sheet.sidebar.search_input)
                                                .xsmall()
                                                .cleanable(true)
                                                .appearance(false),
                                        ),
                                    ),
                            ),
                    )
                    // Schema 分组 + 可展开列目录树
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(
                                div()
                                    .id("sidebar-tree-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.sheet.sidebar.scroll_handle)
                                    .px(px(6.0))
                                    .py(px(8.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .children(grouped.into_iter().enumerate().map(
                                        |(gi, (schema_label, items))| {
                                            let is_collapsed = self
                                                .sheet
                                                .sidebar
                                                .collapsed_schemas
                                                .contains(&schema_label);
                                            let sc_key = schema_label.clone();
                                            let cnt = items.len();
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(1.5))
                                                .child(
                                                    div()
                                                        .id(("sb-schema-hdr", gi))
                                                        .h(px(22.0))
                                                        .px(px(6.0))
                                                        .rounded(px(5.0))
                                                        .cursor_pointer()
                                                        .hover(|s| s.bg(pal.surface_hover))
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if this
                                                                    .sheet
                                                                    .sidebar
                                                                    .collapsed_schemas
                                                                    .contains(&sc_key)
                                                                {
                                                                    this.sheet
                                                                        .sidebar
                                                                        .collapsed_schemas
                                                                        .remove(&sc_key);
                                                                } else {
                                                                    this.sheet
                                                                        .sidebar
                                                                        .collapsed_schemas
                                                                        .insert(sc_key.clone());
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(4.5))
                                                                .child(vec_icon(
                                                                    if is_collapsed {
                                                                        IconName::ChevronRight
                                                                    } else {
                                                                        IconName::ChevronDown
                                                                    },
                                                                    10.5,
                                                                    pal.ink_faint,
                                                                ))
                                                                .child(
                                                                    div()
                                                                        .text_size(px(11.0))
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(pal.ink_muted)
                                                                        .child(schema_label),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .font_features(tabular_nums())
                                                                .text_size(px(10.0))
                                                                .text_color(pal.ink_faint)
                                                                .child(cnt.to_string()),
                                                        ),
                                                )
                                                .when(!is_collapsed, |d| {
                                                    d.children(items.iter().map(
                                                        |(card, forced)| {
                                                            self.render_sidebar_table_branch(
                                                                card,
                                                                forced.as_deref(),
                                                                pal,
                                                                cx,
                                                            )
                                                        },
                                                    ))
                                                })
                                        },
                                    )),
                            )
                            .child(Scrollbar::vertical(&self.sheet.sidebar.scroll_handle)),
                    )
                    // 底部 30px 极简工具栏（融入导入 / 导出 / 密级雷达 / 还原 / 表数）
                    .child(
                        div()
                            .h(px(30.0))
                            .flex_shrink_0()
                            .px(px(6.0))
                            .border_t_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .id("sb-bottom-import")
                                            .cursor_pointer()
                                            .h(px(22.0))
                                            .px(px(6.0))
                                            .rounded(px(5.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.5))
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_secondary)
                                            .tooltip(|w, cx| {
                                                Tooltip::new("导入本地表格或文件夹").build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.pick_and_import_files(win, cx);
                                            }))
                                            .child(vec_icon(IconName::Plus, 11.5, pal.accent))
                                            .child("导入"),
                                    )
                                    .child(
                                        div()
                                            .id("sb-bottom-export")
                                            .cursor_pointer()
                                            .size(px(22.0))
                                            .rounded(px(5.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|w, cx| {
                                                Tooltip::new("打开批量导出工作台").build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.open_export_staging_stage(win, cx);
                                            }))
                                            .child(vec_icon(
                                                IconName::ArrowUpFromLine,
                                                11.5,
                                                pal.jade_ok,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("sb-bottom-radar")
                                            .cursor_pointer()
                                            .size(px(22.0))
                                            .rounded(px(5.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|w, cx| {
                                                Tooltip::new("库表密级雷达与脱敏管理").build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.control.security_subtab =
                                                    SecuritySubTab::AssetRadar;
                                                this.open_preferences_section(
                                                    ControlSection::Security,
                                                    win,
                                                    cx,
                                                );
                                            }))
                                            .child(vec_icon(
                                                IconName::ShieldCheck,
                                                11.5,
                                                pal.amber_warn,
                                            )),
                                    )
                                    .when(can_restore, |d| {
                                        d.child(
                                            div()
                                                .id("sb-bottom-restore")
                                                .cursor_pointer()
                                                .size(px(22.0))
                                                .rounded(px(5.0))
                                                .hover(|s| s.bg(pal.accent_soft))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("还原刚删除的数据表")
                                                        .build(w, cx)
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::RestoreLastDeletedTable,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                    this.show_ephemeral_toast(
                                                        "已还原刚移除的数据表",
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(IconName::Undo2, 11.5, pal.accent)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .pr(px(2.0))
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!("{} 张表", total_tables)),
                            ),
                    ),
            )
            // 6px 隐形拖拽调宽手柄（居中 1px 高亮响应）
            .child(
                div()
                    .id("table-sidebar-resize-handle")
                    .w(px(6.0))
                    .ml(px(-3.0))
                    .mr(px(-3.0))
                    .h_full()
                    .flex_shrink_0()
                    .cursor(CursorStyle::ResizeColumn)
                    .hover(|s| s.bg(pal.accent.opacity(0.26)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.sheet.sidebar.resizing =
                                Some((f32::from(ev.position.x), this.sheet.sidebar.width));
                        }),
                    ),
            )
    }

    /// 已有表但停留在 Folio 时的极简右画布（表清单已统一交由左侧边栏，避免重复堆砌卡片）
    pub(crate) fn render_sidebar_landing_canvas(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total = self.snapshot.folio_cards.len();
        let first_table = self.snapshot.folio_cards.first().map(|c| c.table_ref.clone());
        let pond_on = self.should_render_pond();

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .when(pond_on, |el| {
                el.child(crate::ascii_pond::render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    0.35,
                    cx,
                ))
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(90.0))
            .gap(px(14.0))
            .child(vec_icon(IconName::Table2, 26.0, pal.accent))
            .child(
                div()
                    .text_size(ts.title_md)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(format!("当前库共 {} 张数据表", total)),
            )
            .child(
                div()
                    .text_size(ts.caption)
                    .text_color(pal.ink_muted)
                    .child("从左侧边栏点选任意表即可浏览数据，点表前箭头展开全部字段列"),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when_some(first_table, |d, tbl| {
                        let name = tbl.name.clone();
                        d.child(
                            div()
                                .id("landing-open-first-table")
                                .cursor_pointer()
                                .h(px(32.0))
                                .px(px(14.0))
                                .rounded(px(8.0))
                                .bg(pal.accent)
                                .text_color(pal.accent_fg)
                                .hover(|s| s.opacity(0.92))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.open_table_from_folio(tbl.clone(), win, cx);
                                }))
                                .child(vec_icon(IconName::Table2, 13.0, pal.accent_fg))
                                .child(format!("打开「{}」", name)),
                        )
                    })
                    .child(
                        div()
                            .id("landing-import-more")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px(px(14.0))
                            .rounded(px(8.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| s.bg(pal.surface_hover).border_color(pal.accent_border))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(ts.caption)
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.pick_and_import_files(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowDownToLine, 13.0, pal.accent))
                            .child("导入新表"),
                    ),
            )
    }
}
