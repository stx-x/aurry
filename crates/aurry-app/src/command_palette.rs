//! 全局极速命令面板（`⌘P` / `⌘⇧K`）：Raycast × Linear 级全工作台直达引擎
//!
//! - 统一拼音检索：表名 / 业务备注 / 全量列名 / 工作台指令 / 0-Token Python 配方与口令 / 最近本地库；
//! - 专业前缀过滤：`>` 仅指令 · `@` 仅数据表 · `/` 仅配方与口令 · `#` 仅本地数据库；
//! - 纯键盘闭环：`↑`/`↓` 选择 · `Enter` 立即执行 · `ESC` 秒关，鼠标与键盘零冲突。

use std::path::PathBuf;

use aurry_proto::{
    FolioTableCard, ProceduralSkill, RecentUserDb, SkillKind, SpatialStage, TableRef,
    ThemePreference, UiDensity, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_table_rows, format_warm_time, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::folio_inspector::first_matching_column_name;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, CodeChamberMode};

/// 命令面板前缀过滤作用域
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteScope {
    All,
    Commands,
    Tables,
    Skills,
    Databases,
}

impl PaletteScope {
    pub(crate) fn badge_cn(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Commands => Some("仅指令"),
            Self::Tables => Some("仅数据表"),
            Self::Skills => Some("仅配方与口令"),
            Self::Databases => Some("仅本地数据库"),
        }
    }
}

/// 解析命令面板前缀（`>` / `@` / `/` / `#`）
pub(crate) fn parse_palette_query(raw: &str) -> (PaletteScope, &str) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('>') {
        (PaletteScope::Commands, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('@') {
        (PaletteScope::Tables, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('/') {
        (PaletteScope::Skills, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('#') {
        (PaletteScope::Databases, rest.trim())
    } else {
        (PaletteScope::All, trimmed)
    }
}

#[derive(Debug, Clone)]
pub(crate) enum PaletteAction {
    OpenTable(TableRef),
    SwitchStage(SpatialStage),
    ToggleAgentSpace,
    OpenCodeChamber(CodeChamberMode),
    ImportFiles,
    ImportClipboard,
    OpenExportStudio,
    OpenTableDiff,
    OpenDbFile { create: bool },
    SaveMemoryDb,
    SwitchToMemoryDb,
    TogglePreferences,
    CycleTheme,
    ToggleDensity,
    ClearAllFilters,
    UndoMutation,
    RestoreDeletedTable,
    LoadPythonRecipe(ProceduralSkill),
    FillPromptSkill(ProceduralSkill),
    OpenRecentDb(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteCategory {
    Table,
    Command,
    Skill,
    Database,
}

impl PaletteCategory {
    fn tag_cn(self) -> &'static str {
        match self {
            Self::Table => "表",
            Self::Command => "令",
            Self::Skill => "方",
            Self::Database => "库",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PaletteEntry {
    pub(crate) category: PaletteCategory,
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) shortcut: Option<&'static str>,
    pub(crate) badge: Option<String>,
    pub(crate) is_pinned: bool,
    pub(crate) is_secret: bool,
    pub(crate) is_view: bool,
    pub(crate) action: PaletteAction,
}

/// 命令面板状态容器（挂入 `FolioDomainState`，零新增顶层 `AurryWorkspace` 字段）
pub(crate) struct CommandPaletteState {
    pub(crate) open: bool,
    pub(crate) input: Entity<InputState>,
    pub(crate) selected_idx: usize,
}

impl CommandPaletteState {
    pub(crate) fn init_for_workspace(
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜表名、列名、工作台指令、配方或本地库…（> 指令 · @ 表 · / 配方）")
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.folio.palette.selected_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.execute_selected_palette_entry(window, cx);
                }
                _ => {}
            },
        )
        .detach();

        Self {
            open: false,
            input,
            selected_idx: 0,
        }
    }
}

/// 纯函数构建命令面板匹配列表（便于单元测试完整覆盖）
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_palette_entries(
    raw_query: &str,
    folio_cards: &[FolioTableCard],
    skills: &[ProceduralSkill],
    recent_dbs: &[RecentUserDb],
    is_memory_db: bool,
    has_active_filters: bool,
    can_undo_mutation: bool,
    can_restore_deleted: bool,
    cur_theme: ThemePreference,
    cur_density: UiDensity,
) -> Vec<PaletteEntry> {
    let (scope, kw_raw) = parse_palette_query(raw_query);
    let kw = kw_raw.to_lowercase();
    let mut out = Vec::new();

    // 1. 数据表直达（置顶表优先；支持表名、分区、备注与全量列名拼音检索）
    if matches!(scope, PaletteScope::All | PaletteScope::Tables) {
        let mut matched_tables: Vec<&FolioTableCard> = folio_cards
            .iter()
            .filter(|c| {
                kw.is_empty()
                    || matches_pinyin_text(&c.table_ref.name, &kw)
                    || matches_pinyin_text(&c.table_ref.schema, &kw)
                    || c.user_note
                        .as_deref()
                        .is_some_and(|n| matches_pinyin_text(n, &kw))
                    || c.columns.iter().any(|col| matches_pinyin_text(&col.name, &kw))
            })
            .collect();
        matched_tables.sort_by(|a, b| b.is_pinned.cmp(&a.is_pinned));
        let cap = if scope == PaletteScope::Tables || !kw.is_empty() {
            18
        } else {
            6
        };
        for card in matched_tables.into_iter().take(cap) {
            let scope_lbl = if card.table_ref.is_external {
                format!("外联 · {}", card.table_ref.catalog)
            } else if card.table_ref.schema == "main" {
                "默认分区".to_string()
            } else {
                card.table_ref.schema.clone()
            };
            let hit_col = first_matching_column_name(card, &kw);
            let subtitle = if let Some(ref note) = card.user_note
                && !note.trim().is_empty()
            {
                format!(
                    "{} · {} · {} 列 · {}",
                    scope_lbl,
                    format_cn_table_rows(card.row_count, card.table_ref.is_view),
                    card.column_count,
                    note.trim()
                )
            } else {
                format!(
                    "{} · {} · {} 列",
                    scope_lbl,
                    format_cn_table_rows(card.row_count, card.table_ref.is_view),
                    card.column_count
                )
            };
            out.push(PaletteEntry {
                category: PaletteCategory::Table,
                title: card.table_ref.name.clone(),
                subtitle,
                shortcut: None,
                badge: hit_col.map(|c| format!("含列:{}", c)),
                is_pinned: card.is_pinned,
                is_secret: card.has_secret_columns,
                is_view: card.table_ref.is_view,
                action: PaletteAction::OpenTable(card.table_ref.clone()),
            });
        }
    }

    // 2. 工作台高频指令
    if matches!(scope, PaletteScope::All | PaletteScope::Commands) {
        let next_theme_lbl = match cur_theme {
            ThemePreference::PaperLight => "当前：极地钛白 → 切换至深空黑曜",
            ThemePreference::ObsidianDark => "当前：深空黑曜 → 切换至极地钛白",
        };
        let next_density_lbl = match cur_density {
            UiDensity::Comfortable => "当前：舒展排版 → 切换至紧凑高密模式",
            UiDensity::Compact => "当前：紧凑高密 → 切换至舒展排版模式",
        };

        let mut cmds: Vec<(&str, &str, &str, Option<&'static str>, PaletteAction)> = vec![
            (
                "导入数据文件（Import Studio）",
                "支持 Excel / WPS .et / CSV / Parquet / JSON / ZIP 与批量试密",
                "import dr sj excel csv wps",
                None,
                PaletteAction::ImportFiles,
            ),
            (
                "粘贴剪贴板建表",
                "将剪贴板 TSV / CSV / 网页表格直接解析入库",
                "paste clipboard zt jtb",
                None,
                PaletteAction::ImportClipboard,
            ),
            (
                "批量导出工作台（Export Studio）",
                "多表列裁剪、按列拆分、GB18030/UTF-8 编码与涉密脱敏预演",
                "export dc studio xlsx csv parquet",
                None,
                PaletteAction::OpenExportStudio,
            ),
            (
                "双表极速对账与差异核查",
                "零 SQL 按主键自动比对两张表的新增、删除与字段修改，支持落盘差异表与导出 Excel",
                "diff compare duizhang chayi dz cy",
                None,
                PaletteAction::OpenTableDiff,
            ),
            (
                "切换 AI 沉浸式星轨对话",
                "进入或离开全屏 AI 数据分析空间（空气锁四道铁闸护航）",
                "agent ai chat xinggui dh",
                Some("⌘J"),
                PaletteAction::ToggleAgentSpace,
            ),
            (
                "打开 DuckDB SQL 编辑器",
                "展开当前数据表 SQL 代码舱，支持模板、历史与一键物化新表",
                "sql duckdb query cx bjq",
                Some("⌘E"),
                PaletteAction::OpenCodeChamber(CodeChamberMode::Sql),
            ),
            (
                "打开 Python Workbench 剧本编辑器",
                "本地内置 RustPython 沙箱，零数据出境批量清洗/统计/导出",
                "python py script jb workbench",
                None,
                PaletteAction::OpenCodeChamber(CodeChamberMode::Python),
            ),
            (
                "返回库表总览展厅",
                "浏览全部数据表、分区、结构检查舱与批量治理",
                "folio home tables kb zl",
                None,
                PaletteAction::SwitchStage(SpatialStage::Folio),
            ),
            (
                "打开本地数据库（.duckdb）",
                "挂载并切换至硬盘中的持久化工作库",
                "open db duckdb dksjk",
                None,
                PaletteAction::OpenDbFile { create: false },
            ),
            (
                "新建持久化数据库（.duckdb）",
                "创建新的本地分析工作库文件",
                "new create db xjsjk",
                None,
                PaletteAction::OpenDbFile { create: true },
            ),
            (
                "偏好设置与空气锁涉密护栏",
                "配置大模型、脱敏策略、审计哈希链、界面字号与密码本",
                "settings preferences airlock sz ph",
                Some("⌘,"),
                PaletteAction::TogglePreferences,
            ),
            (
                "切换界面深浅色主题",
                next_theme_lbl,
                "theme dark light zt as",
                None,
                PaletteAction::CycleTheme,
            ),
            (
                "切换界面舒展 / 紧凑排版密度",
                next_density_lbl,
                "density compact comfortable md jc",
                None,
                PaletteAction::ToggleDensity,
            ),
        ];

        if is_memory_db && !folio_cards.is_empty() {
            cmds.insert(
                3,
                (
                    "存盘当前内存库为本地 .duckdb",
                    "将当前纯内存工作区完整转存至本地磁盘持久化保存",
                    "save memory db cp bck",
                    None,
                    PaletteAction::SaveMemoryDb,
                ),
            );
        } else if !is_memory_db {
            cmds.push((
                "切换回纯内存临时工作区",
                "新建干净的内存沙箱用于临时探索，不落盘",
                "memory workspace nck ls",
                None,
                PaletteAction::SwitchToMemoryDb,
            ));
        }
        if has_active_filters {
            cmds.insert(
                0,
                (
                    "清空当前数据表全部筛选条件",
                    "重置所有列头漏斗与全局搜索过滤",
                    "clear filter qksx",
                    None,
                    PaletteAction::ClearAllFilters,
                ),
            );
        }
        if can_undo_mutation {
            cmds.insert(
                0,
                (
                    "撤回上次数据表修改",
                    "无损回滚最近一次 L2 数据修改事务",
                    "undo revert chxg",
                    None,
                    PaletteAction::UndoMutation,
                ),
            );
        }
        if can_restore_deleted {
            cmds.insert(
                0,
                (
                    "还原最近移除的数据表",
                    "从软删保险箱一键恢复刚移除的数据表",
                    "restore deleted table hyb",
                    None,
                    PaletteAction::RestoreDeletedTable,
                ),
            );
        }

        let cmd_cap = if scope == PaletteScope::Commands || !kw.is_empty() {
            16
        } else {
            6
        };
        let mut added = 0usize;
        for (title, sub, aliases, sc, act) in cmds {
            if kw.is_empty()
                || matches_pinyin_text(title, &kw)
                || matches_pinyin_text(sub, &kw)
                || aliases.contains(&kw)
            {
                out.push(PaletteEntry {
                    category: PaletteCategory::Command,
                    title: title.to_string(),
                    subtitle: sub.to_string(),
                    shortcut: sc,
                    badge: None,
                    is_pinned: false,
                    is_secret: false,
                    is_view: false,
                    action: act,
                });
                added += 1;
                if added >= cmd_cap {
                    break;
                }
            }
        }
    }

    // 3. 个人 0-Token Python 配方与 AI 口令
    if matches!(scope, PaletteScope::All | PaletteScope::Skills) {
        for sk in skills {
            if kw.is_empty()
                || matches_pinyin_text(&sk.trigger, &kw)
                || matches_pinyin_text(&sk.description, &kw)
            {
                let is_py = sk.kind == SkillKind::PythonRecipe;
                out.push(PaletteEntry {
                    category: PaletteCategory::Skill,
                    title: sk.trigger.clone(),
                    subtitle: if sk.description.trim().is_empty() {
                        if is_py {
                            "点击载入 Python Workbench 剧本舱随时运行".to_string()
                        } else {
                            "点击填入底部指令舱立即提问".to_string()
                        }
                    } else {
                        sk.description.clone()
                    },
                    shortcut: None,
                    badge: Some(if is_py { "0-Token 配方" } else { "AI 口令" }.into()),
                    is_pinned: false,
                    is_secret: false,
                    is_view: false,
                    action: if is_py {
                        PaletteAction::LoadPythonRecipe(sk.clone())
                    } else {
                        PaletteAction::FillPromptSkill(sk.clone())
                    },
                });
            }
        }
    }

    // 4. 最近打开的本地数据库
    if matches!(scope, PaletteScope::All | PaletteScope::Databases) {
        let cap = if scope == PaletteScope::Databases || !kw.is_empty() {
            10
        } else {
            3
        };
        for db in recent_dbs
            .iter()
            .filter(|d| {
                kw.is_empty()
                    || matches_pinyin_text(&d.name, &kw)
                    || d.path.to_string_lossy().to_lowercase().contains(&kw)
            })
            .take(cap)
        {
            out.push(PaletteEntry {
                category: PaletteCategory::Database,
                title: db.name.clone(),
                subtitle: format!(
                    "{} · {}",
                    format_warm_time(db.last_opened_ts),
                    db.path.display()
                ),
                shortcut: None,
                badge: None,
                is_pinned: false,
                is_secret: false,
                is_view: false,
                action: PaletteAction::OpenRecentDb(db.path.clone()),
            });
        }
    }

    out
}

impl AurryWorkspace {
    /// 打开或收起全局极速命令面板（`⌘P` / `⌘⇧K`）
    pub(crate) fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folio.palette.open = !self.folio.palette.open;
        if self.folio.palette.open {
            self.folio.palette.selected_idx = 0;
            self.folio.quick_switcher_open = false;
            self.db_menu_open = false;
            self.folio.palette.input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn current_palette_entries(&self, cx: &Context<Self>) -> Vec<PaletteEntry> {
        let raw_q = self.folio.palette.input.read(cx).value().to_string();
        let has_filters = self
            .snapshot
            .sheet_page
            .as_ref()
            .is_some_and(|p| !p.active_filters.is_empty() || p.global_search_query.is_some());
        build_palette_entries(
            &raw_q,
            &self.snapshot.folio_cards,
            &self.snapshot.procedural_skills,
            &self.snapshot.recent_user_dbs,
            self.snapshot.workspace_kind.is_in_memory(),
            has_filters,
            self.snapshot.can_undo_mutation,
            self.snapshot.can_restore_deleted,
            self.snapshot.settings.theme,
            self.snapshot.settings.ui_density,
        )
    }

    pub(crate) fn execute_selected_palette_entry(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.current_palette_entries(cx);
        if entries.is_empty() {
            return;
        }
        let idx = self.folio.palette.selected_idx.min(entries.len() - 1);
        let action = entries[idx].action.clone();
        self.execute_palette_action(action, window, cx);
    }

    pub(crate) fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.folio.palette.open = false;
        match action {
            PaletteAction::OpenTable(tref) => {
                self.open_table_from_folio(tref, window, cx);
            }
            PaletteAction::SwitchStage(stage) => {
                self.apply_action(WorkbenchAction::SwitchStage(stage), "用户", window, cx);
            }
            PaletteAction::ToggleAgentSpace => {
                self.toggle_immersive_agent_mode(window, cx);
            }
            PaletteAction::OpenCodeChamber(mode) => {
                self.open_sheet_code_chamber(mode, None, window, cx);
            }
            PaletteAction::ImportFiles => {
                self.pick_and_import_files(window, cx);
            }
            PaletteAction::ImportClipboard => {
                self.import_from_clipboard(window, cx);
            }
            PaletteAction::OpenExportStudio => {
                self.open_export_staging_stage(window, cx);
            }
            PaletteAction::OpenTableDiff => {
                self.open_table_diff_modal(None, None, cx);
            }
            PaletteAction::OpenDbFile { create } => {
                self.pick_and_open_user_db(create, window, cx);
            }
            PaletteAction::SaveMemoryDb => {
                self.pick_and_save_memory_db(false, window, cx);
            }
            PaletteAction::SwitchToMemoryDb => {
                self.apply_action(WorkbenchAction::OpenMemoryWorkspace, "用户", window, cx);
            }
            PaletteAction::TogglePreferences => {
                self.toggle_preferences_stage(window, cx);
            }
            PaletteAction::CycleTheme => {
                let next = match self.snapshot.settings.theme {
                    ThemePreference::PaperLight => ThemePreference::ObsidianDark,
                    ThemePreference::ObsidianDark => ThemePreference::PaperLight,
                };
                self.apply_action(WorkbenchAction::SetTheme(next), "用户", window, cx);
            }
            PaletteAction::ToggleDensity => {
                let next = match self.snapshot.settings.ui_density {
                    UiDensity::Comfortable => UiDensity::Compact,
                    UiDensity::Compact => UiDensity::Comfortable,
                };
                self.apply_action(WorkbenchAction::SetUiDensity(next), "用户", window, cx);
            }
            PaletteAction::ClearAllFilters => {
                self.cancel_live_global_filter(cx);
                self.apply_action(WorkbenchAction::ClearColumnFilters, "用户", window, cx);
            }
            PaletteAction::UndoMutation => {
                self.apply_action(WorkbenchAction::UndoLastMutation, "用户", window, cx);
            }
            PaletteAction::RestoreDeletedTable => {
                self.apply_action(WorkbenchAction::RestoreLastDeletedTable, "用户", window, cx);
            }
            PaletteAction::LoadPythonRecipe(sk) => {
                self.open_sheet_code_chamber(
                    CodeChamberMode::Python,
                    Some(sk.prompt_template.clone()),
                    window,
                    cx,
                );
                self.show_ephemeral_toast(
                    format!("已载入 0-Token 配方「{}」（⌘↵ 运行）", sk.trigger),
                    cx,
                );
            }
            PaletteAction::FillPromptSkill(sk) => {
                let cmd = format!("{} ", sk.trigger);
                self.omni_input.update(cx, |inp, cx| {
                    inp.set_value(cmd, window, cx);
                    inp.focus(window, cx);
                });
                cx.notify();
            }
            PaletteAction::OpenRecentDb(path) => {
                self.apply_action(
                    WorkbenchAction::OpenUserDatabase {
                        path,
                        create: false,
                    },
                    "用户",
                    window,
                    cx,
                );
            }
        }
    }

    /// 渲染 Raycast × Linear 风格全局极速命令面板
    pub(crate) fn render_command_palette_overlay(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let raw_q = self.folio.palette.input.read(cx).value().to_string();
        let (scope, _) = parse_palette_query(&raw_q);
        let entries = self.current_palette_entries(cx);
        let total = entries.len();
        let selected_idx = if total == 0 {
            0
        } else {
            self.folio.palette.selected_idx.min(total - 1)
        };

        div()
            .id("cmd-palette-scrim")
            .absolute()
            .inset_0()
            .bg(pal.scrim())
            .pt(px(82.0))
            .flex()
            .justify_center()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.folio.palette.open = false;
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, win, cx| {
                match ev.keystroke.key.as_str() {
                    "down" => {
                        if total > 0 {
                            this.folio.palette.selected_idx =
                                (this.folio.palette.selected_idx + 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        if total > 0 {
                            this.folio.palette.selected_idx = if this.folio.palette.selected_idx == 0
                            {
                                total - 1
                            } else {
                                this.folio.palette.selected_idx - 1
                            };
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.execute_selected_palette_entry(win, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.folio.palette.open = false;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .id("cmd-palette-card")
                    .occlude()
                    .w(px(628.0))
                    .max_h(px(510.0))
                    .rounded(px(14.0))
                    .bg(pal.glass_hud)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // 顶部极速检索轨
                    .child(
                        div()
                            .h(px(48.0))
                            .px(px(15.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(vec_icon(IconName::Search, 15.5, pal.accent))
                            .when_some(scope.badge_cn(), |d, lbl| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child(lbl),
                                )
                            })
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.folio.palette.input)
                                        .appearance(false)
                                        .cleanable(true),
                                ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.5))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child("ESC"),
                            ),
                    )
                    // 候选结果滚动区
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(80.0))
                            .max_h(px(382.0))
                            .p(px(7.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("cmd-palette-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .when(entries.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py(px(36.0))
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(vec_icon(
                                                    IconName::Search,
                                                    20.0,
                                                    pal.ink_faint,
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(ts.caption)
                                                        .text_color(pal.ink_muted)
                                                        .child("未找到匹配的数据表、工作台指令或配方"),
                                                ),
                                        )
                                    })
                                    .children(entries.into_iter().enumerate().map(|(i, item)| {
                                        let is_sel = i == selected_idx;
                                        let act = item.action.clone();
                                        let (cat_icon, cat_tint) = match item.category {
                                            PaletteCategory::Table => (
                                                if item.is_view {
                                                    IconName::Eye
                                                } else {
                                                    IconName::Table2
                                                },
                                                if item.is_view {
                                                    pal.pulse
                                                } else {
                                                    pal.accent
                                                },
                                            ),
                                            PaletteCategory::Command => {
                                                (IconName::Zap, pal.jade_ok)
                                            }
                                            PaletteCategory::Skill => {
                                                (IconName::Sparkles, pal.pulse)
                                            }
                                            PaletteCategory::Database => {
                                                (IconName::Database, pal.amber_warn)
                                            }
                                        };

                                        div()
                                            .id(("cmd-pal-row", i))
                                            .cursor_pointer()
                                            .relative()
                                            .px(px(10.0))
                                            .py(px(8.0))
                                            .rounded(px(8.5))
                                            .bg(if is_sel {
                                                pal.accent_soft
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .border_1()
                                            .border_color(if is_sel {
                                                pal.accent_border
                                            } else {
                                                gpui_kit::transparent_black()
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.execute_palette_action(act.clone(), win, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(9.0))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(26.0))
                                                            .rounded(px(7.0))
                                                            .bg(cat_tint.opacity(0.14))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(vec_icon(
                                                                cat_icon, 13.0, cat_tint,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(1.5))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(6.0))
                                                                    .when(item.is_pinned, |d| {
                                                                        d.child(vec_icon(
                                                                            IconName::Pin,
                                                                            10.5,
                                                                            pal.amber_warn,
                                                                        ))
                                                                    })
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .overflow_hidden()
                                                                            .whitespace_nowrap()
                                                                            .text_ellipsis()
                                                                            .text_size(ts.body)
                                                                            .font_weight(if is_sel {
                                                                                FontWeight::SEMIBOLD
                                                                            } else {
                                                                                FontWeight::MEDIUM
                                                                            })
                                                                            .text_color(
                                                                                pal.ink_primary,
                                                                            )
                                                                            .child(item.title),
                                                                    )
                                                                    .when(item.is_secret, |d| {
                                                                        d.child(vec_icon(
                                                                            IconName::Shield,
                                                                            11.0,
                                                                            pal.amber_warn,
                                                                        ))
                                                                    })
                                                                    .when_some(item.badge, |d, b| {
                                                                        d.child(
                                                                            div()
                                                                                .flex_shrink_0()
                                                                                .px(px(5.5))
                                                                                .py(px(1.0))
                                                                                .rounded(px(4.5))
                                                                                .bg(pal.surface_subtle)
                                                                                .border_1()
                                                                                .border_color(
                                                                                    pal.border,
                                                                                )
                                                                                .text_size(px(9.5))
                                                                                .text_color(
                                                                                    pal.accent,
                                                                                )
                                                                                .child(b),
                                                                        )
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(px(10.5))
                                                                    .text_color(pal.ink_muted)
                                                                    .child(item.subtitle),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .when_some(item.shortcut, |d, sc| {
                                                        d.child(
                                                            div()
                                                                .px(px(6.0))
                                                                .py(px(1.5))
                                                                .rounded(px(4.5))
                                                                .bg(pal.surface_subtle)
                                                                .border_1()
                                                                .border_color(pal.border)
                                                                .font_family(mono_font_family())
                                                                .text_size(px(10.0))
                                                                .text_color(pal.ink_secondary)
                                                                .child(sc),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .px(px(5.5))
                                                            .py(px(1.5))
                                                            .rounded(px(4.5))
                                                            .bg(cat_tint.opacity(0.12))
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(cat_tint)
                                                            .child(item.category.tag_cn()),
                                                    )
                                                    .when(is_sel, |d| {
                                                        d.child(vec_icon(
                                                            IconName::CornerDownLeft,
                                                            11.5,
                                                            pal.accent,
                                                        ))
                                                    }),
                                            )
                                    })),
                            ),
                    )
                    // 底部极简快捷键提示轨
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(14.0))
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(10.0))
                            .text_color(pal.ink_faint)
                            .child("↑↓ 选择  ·  ↵ 执行  ·  > 指令  ·  @ 表  ·  / 配方  ·  # 库")
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .child(format!("{} 项候选", total)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use aurry_proto::{FolioTableCard, SheetColumn, TableRef, ThemePreference, UiDensity};

    use super::{PaletteCategory, PaletteScope, build_palette_entries, parse_palette_query};

    fn sample_card(name: &str, col: &str, pinned: bool) -> FolioTableCard {
        FolioTableCard {
            table_ref: TableRef {
                catalog: "memory".into(),
                schema: "main".into(),
                name: name.to_string(),
                is_view: false,
                is_external: false,
            },
            row_count: 100,
            column_count: 1,
            columns: vec![SheetColumn {
                name: col.to_string(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: aurry_proto::SensitivityLevel::Public,
            }],
            preview_headers: vec![col.to_string()],
            preview_types: vec!["文本".into()],
            preview_numeric: vec![false],
            preview_secret: vec![false],
            preview_rows: Vec::new(),
            numeric_col_count: 0,
            temporal_col_count: 0,
            text_col_count: 1,
            has_secret_columns: false,
            provenance: None,
            is_pinned: pinned,
            user_note: None,
        }
    }

    #[test]
    fn prefix_parser_routes_scopes_accurately() {
        assert_eq!(parse_palette_query("> 导出"), (PaletteScope::Commands, "导出"));
        assert_eq!(parse_palette_query("@xs"), (PaletteScope::Tables, "xs"));
        assert_eq!(parse_palette_query("/洗表"), (PaletteScope::Skills, "洗表"));
        assert_eq!(parse_palette_query("#prod"), (PaletteScope::Databases, "prod"));
        assert_eq!(parse_palette_query("销售"), (PaletteScope::All, "销售"));
    }

    #[test]
    fn palette_ranks_pinned_tables_first_and_matches_columns_by_pinyin() {
        let cards = vec![
            sample_card("普通明细表", "客户身份证号", false),
            sample_card("核心底账表", "实发金额", true),
        ];
        let all_default = build_palette_entries(
            "@",
            &cards,
            &[],
            &[],
            true,
            false,
            false,
            false,
            ThemePreference::ObsidianDark,
            UiDensity::Comfortable,
        );
        assert_eq!(all_default.len(), 2);
        assert_eq!(all_default[0].title, "核心底账表", "置顶表必须优先排前");

        let col_hit = build_palette_entries(
            "sfje",
            &cards,
            &[],
            &[],
            true,
            false,
            false,
            false,
            ThemePreference::ObsidianDark,
            UiDensity::Comfortable,
        );
        assert!(
            col_hit
                .iter()
                .any(|e| e.category == PaletteCategory::Table
                    && e.title == "核心底账表"
                    && e.badge.as_deref() == Some("含列:实发金额")),
            "应支持按列名拼音首字母命中所属表并带出含列徽标"
        );
    }
}
