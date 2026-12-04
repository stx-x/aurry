//! SQL / Python 双引擎代码舱专业工作台：
//! 语境感知智能模板、持久化运行历史与星标片段、SQL 一键物化新表/视图、Python 0-Token 配方库与 AI 报错秒修。

use aurry_proto::{
    CodeRunHistoryItem, ProceduralSkill, SheetColumn, SkillKind, SpatialStage, TableRef,
    WorkbenchAction,
};
use aurry_storage::cn_format::format_warm_time;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_cell_actions::quote_sql_ident;
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, CodeChamberMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChamberSubPanel {
    Templates,
    History,
    Materialize,
    Recipes,
    SaveRecipe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistoryFilter {
    #[default]
    All,
    Sql,
    Python,
    Starred,
}

/// 代码舱专业治理状态（作为单个子字段挂入 `SheetDomainState`，保持领域高内聚）
pub(crate) struct ChamberWorkbenchState {
    pub(crate) history_items: Vec<CodeRunHistoryItem>,
    pub(crate) active_panel: Option<ChamberSubPanel>,
    pub(crate) history_filter: HistoryFilter,
    pub(crate) materialize_name_input: Entity<InputState>,
    pub(crate) materialize_as_view: bool,
    pub(crate) recipe_trigger_input: Entity<InputState>,
    pub(crate) recipe_desc_input: Entity<InputState>,
}

impl ChamberWorkbenchState {
    pub(crate) fn init_for_workspace(
        initial_history: Vec<CodeRunHistoryItem>,
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        let materialize_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("新表或视图名称，回车物化")
        });
        let recipe_trigger_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("口令触发词（如 /洗月报）")
        });
        let recipe_desc_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("一句话说明用途（如：清洗空行并按部门汇总导出）")
        });

        cx.subscribe_in(
            &materialize_name_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_materialize_sql(window, cx);
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &recipe_desc_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_save_python_recipe(window, cx);
                }
            },
        )
        .detach();

        Self {
            history_items: initial_history,
            active_panel: None,
            history_filter: HistoryFilter::All,
            materialize_name_input,
            materialize_as_view: false,
            recipe_trigger_input,
            recipe_desc_input,
        }
    }
}

/// 跳过 SQL 前导空白、单行 `--` 注释与块级 `/* ... */` 注释，返回首关键字切片
fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = match rest.find('\n') {
                Some(idx) => &rest[idx + 1..],
                None => "",
            };
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = match rest.find("*/") {
                Some(idx) => &rest[idx + 2..],
                None => "",
            };
        } else {
            return s;
        }
    }
}

/// 安全将一条查询 SQL 包装为 `CREATE OR REPLACE TABLE / VIEW "<name>" AS ...`
pub(crate) fn build_materialize_sql(
    raw_sql: &str,
    target_name: &str,
    as_view: bool,
) -> Result<String, String> {
    let clean_name = target_name.trim();
    if clean_name.is_empty() {
        return Err("请输入目标表名或视图名".into());
    }
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err("当前 SQL 编辑器内容为空".into());
    }
    let body = strip_leading_sql_comments(trimmed);
    let first_kw = body
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if !matches!(
        first_kw.as_str(),
        "SELECT" | "WITH" | "FROM" | "VALUES" | "PIVOT" | "UNPIVOT" | "SUMMARIZE" | "TABLE"
    ) {
        return Err(format!(
            "仅支持将查询语句（SELECT / WITH / SUMMARIZE 等）物化为新表或视图，当前首词为「{}」",
            if first_kw.is_empty() { "空" } else { &first_kw }
        ));
    }
    let qname = quote_sql_ident(clean_name);
    if as_view {
        Ok(format!("CREATE OR REPLACE VIEW {} AS\n{};", qname, trimmed))
    } else {
        Ok(format!(
            "CREATE OR REPLACE TABLE {} AS\n(\n{}\n);",
            qname, trimmed
        ))
    }
}

/// 生成语境感知的 DuckDB SQL 快捷分析模板（自动带入当前表与真实维度/数值列名）
pub(crate) fn build_sql_templates(
    table: Option<&TableRef>,
    cols: &[SheetColumn],
) -> Vec<(&'static str, &'static str, String)> {
    let q_tbl = table
        .map(|t| t.qualified_sql())
        .unwrap_or_else(|| "\"数据表\"".to_string());
    let base_name = table.map(|t| t.name.as_str()).unwrap_or("数据表");
    let dim_col = cols
        .iter()
        .find(|c| !c.is_numeric)
        .or_else(|| cols.first())
        .map(|c| quote_sql_ident(&c.name))
        .unwrap_or_else(|| "\"维度列\"".to_string());
    let num_col = cols
        .iter()
        .find(|c| c.is_numeric)
        .map(|c| quote_sql_ident(&c.name));

    let group_sql = match num_col {
        Some(ref nc) => format!(
            "SELECT\n  {dim_col},\n  COUNT(*) AS \"记录数\",\n  SUM({nc}) AS \"合计\",\n  ROUND(AVG({nc}), 2) AS \"均值\"\nFROM {q_tbl}\nGROUP BY {dim_col}\nORDER BY \"合计\" DESC\nLIMIT 20;"
        ),
        None => format!(
            "SELECT\n  {dim_col},\n  COUNT(*) AS \"记录数\"\nFROM {q_tbl}\nGROUP BY {dim_col}\nORDER BY \"记录数\" DESC\nLIMIT 20;"
        ),
    };

    let dup_sql = format!(
        "SELECT\n  {dim_col},\n  COUNT(*) AS \"重复次数\"\nFROM {q_tbl}\nGROUP BY {dim_col}\nHAVING COUNT(*) > 1\nORDER BY \"重复次数\" DESC\nLIMIT 100;"
    );

    let summarize_sql = format!("SUMMARIZE SELECT * FROM {q_tbl};");

    let top_sql = match num_col {
        Some(ref nc) => format!(
            "SELECT *\nFROM {q_tbl}\nORDER BY {nc} DESC NULLS LAST\nLIMIT 100;"
        ),
        None => format!("SELECT *\nFROM {q_tbl}\nLIMIT 100;"),
    };

    let dedup_name = quote_sql_ident(&format!("{}_去重版", base_name));
    let dedup_sql = format!(
        "CREATE OR REPLACE TABLE {dedup_name} AS\nSELECT DISTINCT *\nFROM {q_tbl};"
    );

    vec![
        ("分组聚合 TOP 20", "按首维度列汇总计数与均值", group_sql),
        ("重复键值核查", "定位重复出现的记录与频次", dup_sql),
        ("全表空值与分布体检", "DuckDB SUMMARIZE 一键出报告", summarize_sql),
        ("极值 Top 100 抽样", "按首数值列降序定位头部记录", top_sql),
        ("去重物化新表", "生成去重副本，不改原表", dedup_sql),
    ]
}

/// 生成语境感知的 RustPython Workbench 快捷剧本模板（100% 匹配内置 `aurry.*` API）
pub(crate) fn build_python_templates(
    table: Option<&TableRef>,
    cols: &[SheetColumn],
) -> Vec<(&'static str, &'static str, String)> {
    let tbl_name = table.map(|t| t.name.as_str()).unwrap_or("当前数据表");
    let q_tbl = table
        .map(|t| t.qualified_sql())
        .unwrap_or_else(|| "\"当前数据表\"".to_string());
    let dim_raw = cols
        .iter()
        .find(|c| !c.is_numeric)
        .or_else(|| cols.first())
        .map(|c| c.name.as_str())
        .unwrap_or("维度列");
    let num_raw = cols
        .iter()
        .find(|c| c.is_numeric)
        .map(|c| c.name.as_str());

    let stats_py = format!(
        "# 统计当前表「{tbl_name}」基础规模与结构\n\
res = aurry.sql('SELECT COUNT(*) AS cnt FROM {q_tbl}')\n\
print('总行数:', res.scalar())\n\
info = aurry.schema({tbl_name:?})\n\
print('字段清单:', [c['name'] for c in info.get('columns', [])])\n"
    );

    let clean_py = format!(
        "# 清洗当前表并物化为新表（零数据出境）\n\
rows = aurry.read_table({tbl_name:?}, limit=20000).to_dicts()\n\
cleaned = [\n\
    {{k: (v.strip() if isinstance(v, str) else v) for k, v in r.items()}}\n\
    for r in rows\n\
    if any(v is not None and str(v).strip() != '' for v in r.values())\n\
]\n\
aurry.save_table('{tbl_name}_清洗版', cleaned, note='Python 沙箱去空清洗生成', show=True)\n\
print(f'已写入 {{len(cleaned)}} 行至 {tbl_name}_清洗版')\n"
    );

    let agg_py = match num_raw {
        Some(nc) => format!(
            "# 按「{dim_raw}」分组汇总「{nc}」并生成汇总表与图表\n\
sql = '''\n\
SELECT \"{dim_raw}\" AS 维度, COUNT(*) AS 笔数, ROUND(SUM(\"{nc}\"), 2) AS 总额\n\
FROM {q_tbl}\n\
GROUP BY \"{dim_raw}\"\n\
ORDER BY 总额 DESC\n\
LIMIT 15\n\
'''\n\
res = aurry.sql(sql)\n\
print(res.summary())\n\
aurry.save_sql_table('{tbl_name}_汇总', sql, note='按{dim_raw}汇总', show=True)\n"
        ),
        None => format!(
            "# 按「{dim_raw}」统计频次并生成汇总新表\n\
sql = '''\n\
SELECT \"{dim_raw}\" AS 维度, COUNT(*) AS 笔数\n\
FROM {q_tbl}\n\
GROUP BY \"{dim_raw}\"\n\
ORDER BY 笔数 DESC\n\
LIMIT 20\n\
'''\n\
res = aurry.sql(sql)\n\
print(res.summary())\n\
aurry.save_sql_table('{tbl_name}_频次汇总', sql, show=True)\n"
        ),
    };

    let export_py = format!(
        "# 将当前表脱敏导出为本地 Excel (.xlsx)\n\
receipt = aurry.export({tbl_name:?}, '{tbl_name}_安全导出.xlsx', format='xlsx', mask_secret=True)\n\
print('导出完成:', receipt)\n"
    );

    vec![
        ("读取规模与字段体检", "打印行数与表结构字段", stats_py),
        ("去空清洗并写新表", "逐行裁剪空白并安全另存新表", clean_py),
        ("分组汇总并建表", "SQL 聚合 + 自动物化汇总新表", agg_py),
        ("涉密脱敏一键导出", "调用本地导出引擎生成脱敏 Excel", export_py),
    ]
}

/// 构造「让 AI 修复 SQL 报错」的高精度上下文提示词
pub(crate) fn build_ai_fix_sql_prompt(
    sql: &str,
    error_msg: &str,
    table: Option<&TableRef>,
) -> String {
    let tbl_hint = table
        .map(|t| format!("当前聚焦表：`{}`。\n", t.qualified_sql()))
        .unwrap_or_default();
    format!(
        "{}我在 DuckDB SQL 编辑器运行以下查询时报错，请结合表结构帮我定位原因并给出可直接运行的修正 SQL：\n\n报错信息：\n{}\n\n原 SQL：\n```sql\n{}\n```",
        tbl_hint,
        error_msg.trim(),
        sql.trim()
    )
}

impl AurryWorkspace {
    /// 打开数据表工作台并展开 SQL / Python 代码舱（可从命令面板或配方库直接唤起）
    pub(crate) fn open_sheet_code_chamber(
        &mut self,
        mode: CodeChamberMode,
        initial_code: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sheet.code_chamber_mode = mode;
        self.sheet.sql_pane_open = true;
        if let Some(code) = initial_code {
            match mode {
                CodeChamberMode::Sql => {
                    self.sheet.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(code, window, cx);
                    });
                }
                CodeChamberMode::Python => {
                    self.sheet.python_editor.update(cx, |ed, cx| {
                        ed.set_value(code, window, cx);
                    });
                }
            }
        }
        if self.snapshot.stage != SpatialStage::Sheet {
            if let Some(tbl) = self
                .snapshot
                .focused_table
                .clone()
                .or_else(|| self.snapshot.folio_cards.first().map(|c| c.table_ref.clone()))
            {
                self.open_table_from_folio(tbl, window, cx);
            } else {
                self.show_ephemeral_toast("请先导入或打开任意数据表后再使用代码舱", cx);
                return;
            }
        }
        match mode {
            CodeChamberMode::Sql => {
                self.sheet.sql_editor.update(cx, |ed, cx| ed.focus(window, cx));
            }
            CodeChamberMode::Python => {
                self.sheet.python_editor.update(cx, |ed, cx| ed.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// 异步写入 SQL / Python 运行历史并更新界面列表（零 UI 线程阻塞）
    pub(crate) fn record_chamber_run_history(
        &mut self,
        mode: &'static str,
        code: String,
        summary: String,
        elapsed_ms: u64,
        ok: bool,
        cx: &mut Context<Self>,
    ) {
        let trimmed = code.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let kernel = self.kernel.clone();
        let mode_s = mode.to_string();
        cx.spawn(async move |this, cx| {
            if let Ok(items) = kernel
                .record_code_run_and_list(mode_s, trimmed, summary, elapsed_ms, ok)
                .await
            {
                let _ = this.update(cx, |this, cx| {
                    this.sheet.chamber.history_items = items;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 切换数据库时异步刷新当前库的代码舱历史记录
    pub(crate) fn refresh_chamber_run_history(&mut self, cx: &mut Context<Self>) {
        let kernel = self.kernel.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(items) = kernel.list_code_run_history(80).await {
                let _ = this.update(cx, |this, cx| {
                    this.sheet.chamber.history_items = items;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 将当前 SQL 编辑器中的查询一键物化为物理表或 SQL 视图
    pub(crate) fn commit_materialize_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_name = self
            .sheet
            .chamber
            .materialize_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let raw_sql = {
            let ed = self.sheet.sql_editor.read(cx);
            let sel = ed.selected_text().to_string();
            if !sel.trim().is_empty() {
                sel
            } else {
                ed.value().to_string()
            }
        };
        let as_view = self.sheet.chamber.materialize_as_view;
        match build_materialize_sql(&raw_sql, &target_name, as_view) {
            Ok(ddl) => {
                self.sheet.chamber.active_panel = None;
                let kind_cn = if as_view { "SQL 视图" } else { "物理表" };
                self.record_chamber_run_history(
                    "sql",
                    ddl.clone(),
                    format!("物化{}「{}」", kind_cn, target_name),
                    0,
                    true,
                    cx,
                );
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql: ddl,
                        summary_tag: Some(format!("物化{}", kind_cn)),
                    },
                    "用户",
                    window,
                    cx,
                );
                self.show_ephemeral_toast(
                    format!("正在将查询物化为{}「{}」…", kind_cn, target_name),
                    cx,
                );
            }
            Err(msg) => {
                self.show_ephemeral_toast(msg, cx);
            }
        }
    }

    /// 将当前 Python 编辑器剧本保存为可跨会话复用的 0-Token 本地 Python 配方
    pub(crate) fn commit_save_python_recipe(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_trigger = self
            .sheet
            .chamber
            .recipe_trigger_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let desc = self
            .sheet
            .chamber
            .recipe_desc_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let code = self.sheet.python_editor.read(cx).value().trim().to_string();
        if raw_trigger.is_empty() {
            self.show_ephemeral_toast("请输入配方触发词（如 /月度清洗）", cx);
            return;
        }
        if code.is_empty() {
            self.show_ephemeral_toast("当前 Python 编辑器内容为空，无法保存配方", cx);
            return;
        }
        let trigger = if raw_trigger.starts_with('/') {
            raw_trigger
        } else {
            format!("/{}", raw_trigger)
        };
        let trig_disp = trigger.clone();
        self.sheet.chamber.active_panel = None;
        self.sheet
            .chamber
            .recipe_trigger_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.sheet
            .chamber
            .recipe_desc_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.apply_action(
            WorkbenchAction::SavePythonRecipe {
                trigger,
                description: if desc.is_empty() {
                    "零 Token 本地 Python 自动化剧本".into()
                } else {
                    desc
                },
                script: code,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已保存 0-Token 配方「{}」（可在 ⌘P 或指令舱随时调用）", trig_disp),
            cx,
        );
    }

    /// 一键将当前 SQL 报错发给 AI 助手诊断并给出修正 SQL
    pub(crate) fn ask_ai_to_fix_sql_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(err_msg) = self.sheet.last_sql_error.clone() else {
            return;
        };
        let sql = self.sheet.sql_editor.read(cx).value().to_string();
        let prompt = build_ai_fix_sql_prompt(&sql, &err_msg, self.snapshot.focused_table.as_ref());
        self.handle_omni_submit(&prompt, window, cx);
    }

    /// 渲染 Python 沙箱执行控制台中的可点击回执胶囊（点击新表直达数据表 · 点击导出文件定位访达）
    pub(crate) fn render_py_console_receipt_chips(
        &self,
        created_tables: &[(String, u64)],
        exported_files: &[String],
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(5.0))
            .children(
                created_tables
                    .iter()
                    .take(3)
                    .enumerate()
                    .map(|(ci, (t_name, rows))| {
                        let jump_name = t_name.clone();
                        div()
                            .id(("py-new-tbl-chip", ci))
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(pal.jade_soft)
                            .hover(|s| s.opacity(0.85))
                            .text_size(px(9.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.jade_ok)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                if let Some(card) = this
                                    .snapshot
                                    .folio_cards
                                    .iter()
                                    .find(|c| c.table_ref.name == jump_name)
                                    .cloned()
                                {
                                    this.open_table_from_folio(card.table_ref, win, cx);
                                }
                            }))
                            .child(format!("↗ {}({}行)", t_name, rows))
                    }),
            )
            .when(!exported_files.is_empty(), |row| {
                let first_file = exported_files[0].clone();
                let cnt = exported_files.len();
                row.child(
                    div()
                        .id("py-exp-file-chip")
                        .cursor_pointer()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(pal.accent_soft)
                        .hover(|s| s.opacity(0.85))
                        .text_size(px(9.5))
                        .text_color(pal.accent)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reveal_exported_path(std::path::Path::new(&first_file), cx);
                        }))
                        .child(format!("↗ 已导出 {} 份", cnt)),
                )
            })
    }

    /// 代码舱顶部 `28px` 精密微控轨（模板 · 历史 · 物化新表 / 0-Token 配方 · 插入当前表名）
    pub(crate) fn render_chamber_micro_bar(
        &self,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_py = self.sheet.code_chamber_mode == CodeChamberMode::Python;
        let active_panel = self.sheet.chamber.active_panel;
        let hist_count = self.sheet.chamber.history_items.len();
        let py_recipes_count = self
            .snapshot
            .procedural_skills
            .iter()
            .filter(|s| s.kind == SkillKind::PythonRecipe)
            .count();
        let focused_tbl = self.snapshot.focused_table.clone();

        div()
            .w_full()
            .h(px(26.0))
            .flex_shrink_0()
            .pb(px(4.0))
            .border_b_1()
            .border_color(pal.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    // 模板按钮
                    .child(self.render_chamber_chip_btn(
                        "ch-btn-tpl",
                        IconName::BookOpen,
                        "模板",
                        None,
                        active_panel == Some(ChamberSubPanel::Templates),
                        pal.accent,
                        pal,
                        cx,
                        |this, _, cx| {
                            this.sheet.chamber.active_panel =
                                if this.sheet.chamber.active_panel
                                    == Some(ChamberSubPanel::Templates)
                                {
                                    None
                                } else {
                                    Some(ChamberSubPanel::Templates)
                                };
                            cx.notify();
                        },
                    ))
                    // 运行历史按钮
                    .child(self.render_chamber_chip_btn(
                        "ch-btn-hist",
                        IconName::Clock,
                        "历史",
                        if hist_count > 0 {
                            Some(format!("{}", hist_count))
                        } else {
                            None
                        },
                        active_panel == Some(ChamberSubPanel::History),
                        pal.accent,
                        pal,
                        cx,
                        |this, _, cx| {
                            this.sheet.chamber.active_panel =
                                if this.sheet.chamber.active_panel == Some(ChamberSubPanel::History)
                                {
                                    None
                                } else {
                                    Some(ChamberSubPanel::History)
                                };
                            cx.notify();
                        },
                    ))
                    // SQL 专属：一键物化为新表或视图
                    .when(!is_py, |d| {
                        let default_name = focused_tbl
                            .as_ref()
                            .map(|t| format!("{}_结果", t.name))
                            .unwrap_or_else(|| "查询结果表".to_string());
                        d.child(self.render_chamber_chip_btn(
                            "ch-btn-mat",
                            IconName::TableProperties,
                            "存为新表/视图",
                            None,
                            active_panel == Some(ChamberSubPanel::Materialize),
                            pal.jade_ok,
                            pal,
                            cx,
                            move |this, win, cx| {
                                if this.sheet.chamber.active_panel
                                    == Some(ChamberSubPanel::Materialize)
                                {
                                    this.sheet.chamber.active_panel = None;
                                } else {
                                    this.sheet.chamber.active_panel =
                                        Some(ChamberSubPanel::Materialize);
                                    let dn = default_name.clone();
                                    this.sheet.chamber.materialize_name_input.update(
                                        cx,
                                        |s, cx| {
                                            s.set_value(dn, win, cx);
                                            s.focus(win, cx);
                                        },
                                    );
                                }
                                cx.notify();
                            },
                        ))
                    })
                    // Python 专属：0-Token 配方库 + 保存当前剧本为配方
                    .when(is_py, |d| {
                        d.child(self.render_chamber_chip_btn(
                            "ch-btn-recipes",
                            IconName::Sparkles,
                            "配方库",
                            if py_recipes_count > 0 {
                                Some(format!("{}", py_recipes_count))
                            } else {
                                None
                            },
                            active_panel == Some(ChamberSubPanel::Recipes),
                            pal.pulse,
                            pal,
                            cx,
                            |this, _, cx| {
                                this.sheet.chamber.active_panel =
                                    if this.sheet.chamber.active_panel
                                        == Some(ChamberSubPanel::Recipes)
                                    {
                                        None
                                    } else {
                                        Some(ChamberSubPanel::Recipes)
                                    };
                                cx.notify();
                            },
                        ))
                        .child(self.render_chamber_chip_btn(
                            "ch-btn-save-recipe",
                            IconName::Save,
                            "存为配方",
                            None,
                            active_panel == Some(ChamberSubPanel::SaveRecipe),
                            pal.jade_ok,
                            pal,
                            cx,
                            |this, win, cx| {
                                if this.sheet.chamber.active_panel
                                    == Some(ChamberSubPanel::SaveRecipe)
                                {
                                    this.sheet.chamber.active_panel = None;
                                } else {
                                    this.sheet.chamber.active_panel =
                                        Some(ChamberSubPanel::SaveRecipe);
                                    this.sheet.chamber.recipe_trigger_input.update(
                                        cx,
                                        |s, cx| s.focus(win, cx),
                                    );
                                }
                                cx.notify();
                            },
                        ))
                    })
                    // 当前聚焦表快插胶囊（单击即复制表引用名，写 JOIN/子查询零手敲）
                    .when_some(focused_tbl, |d, tbl| {
                        let copy_txt = if is_py {
                            format!("{:?}", tbl.name)
                        } else {
                            tbl.qualified_sql()
                        };
                        let name_disp = tbl.name.clone();
                        d.child(div().w(px(1.0)).h(px(11.0)).bg(pal.border))
                            .child(
                                div()
                                    .id("ch-copy-table-ref")
                                    .cursor_pointer()
                                    .h(px(20.0))
                                    .max_w(px(180.0))
                                    .px(px(6.5))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .tooltip(|w, cx| {
                                        Tooltip::new("点击复制当前表 SQL/Python 引用名")
                                            .build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_txt.clone(),
                                        ));
                                        this.show_ephemeral_toast(
                                            format!("已复制引用：{}", copy_txt),
                                            cx,
                                        );
                                    }))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(vec_icon(IconName::Copy, 9.5, pal.ink_faint))
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .font_family(mono_font_family())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_muted)
                                            .child(name_disp),
                                    ),
                            )
                    }),
            )
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_faint)
                    .child("⌘↵ 运行 · ⌘/ 注释 · 框选仅跑片段"),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chamber_chip_btn(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        count_badge: Option<String>,
        active: bool,
        tint: Hsla,
        pal: InkPalette,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .h(px(21.0))
            .px(px(7.5))
            .rounded(px(5.5))
            .bg(if active {
                tint.opacity(0.16)
            } else {
                pal.surface_subtle
            })
            .border_1()
            .border_color(if active {
                tint.opacity(0.55)
            } else {
                pal.hairline
            })
            .hover(|s| s.bg(pal.surface_hover).border_color(pal.border_strong))
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(10.5))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(if active { tint } else { pal.ink_secondary })
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(vec_icon(icon, 10.5, if active { tint } else { pal.ink_muted }))
            .child(label)
            .when_some(count_badge, |d, cnt| {
                d.child(
                    div()
                        .font_features(tabular_nums())
                        .text_size(px(9.5))
                        .text_color(if active { tint } else { pal.ink_faint })
                        .child(cnt),
                )
            })
    }

    /// 渲染当前展开的代码舱内联子抽屉（模板 / 历史 / 物化新表 / Python 配方库 / 存为配方）
    pub(crate) fn render_chamber_active_drawer(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let panel = self.sheet.chamber.active_panel?;
        let is_py = self.sheet.code_chamber_mode == CodeChamberMode::Python;
        let cols: &[SheetColumn] = self
            .snapshot
            .sheet_page
            .as_ref()
            .map(|p| p.columns.as_slice())
            .unwrap_or(&[]);
        let focused = self.snapshot.focused_table.as_ref();

        let body = match panel {
            ChamberSubPanel::Templates => {
                let templates = if is_py {
                    build_python_templates(focused, cols)
                } else {
                    build_sql_templates(focused, cols)
                };
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(templates.into_iter().enumerate().map(|(i, (title, sub, code))| {
                        div()
                            .id(("ch-tpl-card", i))
                            .cursor_pointer()
                            .w(px(210.0))
                            .px(px(9.0))
                            .py(px(6.5))
                            .rounded(px(7.5))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .hover(|s| {
                                s.bg(pal.surface_hover)
                                    .border_color(pal.accent_border)
                            })
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let snippet = code.clone();
                                if is_py {
                                    this.sheet.python_editor.update(cx, |ed, cx| {
                                        ed.set_value(snippet, win, cx);
                                        ed.focus(win, cx);
                                    });
                                } else {
                                    this.sheet.sql_editor.update(cx, |ed, cx| {
                                        ed.set_value(snippet, win, cx);
                                        ed.focus(win, cx);
                                    });
                                }
                                this.sheet.chamber.active_panel = None;
                                this.show_ephemeral_toast(
                                    format!("已填入模板「{}」（⌘↵ 立即运行）", title),
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_muted)
                                    .child(sub),
                            )
                    }))
                    .into_any_element()
            }
            ChamberSubPanel::History => {
                let flt = self.sheet.chamber.history_filter;
                let items: Vec<CodeRunHistoryItem> = self
                    .sheet
                    .chamber
                    .history_items
                    .iter()
                    .filter(|it| match flt {
                        HistoryFilter::All => true,
                        HistoryFilter::Sql => it.mode == "sql",
                        HistoryFilter::Python => it.mode == "python",
                        HistoryFilter::Starred => it.pinned,
                    })
                    .cloned()
                    .collect();

                let filter_tabs = [
                    (HistoryFilter::All, "全部"),
                    (HistoryFilter::Sql, "SQL"),
                    (HistoryFilter::Python, "PY"),
                    (HistoryFilter::Starred, "★ 星标"),
                ];

                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children(filter_tabs.into_iter().enumerate().map(
                                        |(i, (f, lbl))| {
                                            let active = flt == f;
                                            div()
                                                .id(("ch-hist-flt", i))
                                                .cursor_pointer()
                                                .px(px(7.0))
                                                .py(px(1.5))
                                                .rounded(px(5.0))
                                                .bg(if active {
                                                    pal.accent_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .text_size(px(10.0))
                                                .font_weight(if active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if active {
                                                    pal.accent
                                                } else {
                                                    pal.ink_muted
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.sheet.chamber.history_filter = f;
                                                    cx.notify();
                                                }))
                                                .child(lbl)
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child("点击载入编辑器 · 右侧一键复跑或星标收藏"),
                            ),
                    )
                    .child(
                        div()
                            .max_h(px(126.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("ch-hist-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .when(items.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py(px(18.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(11.0))
                                                .text_color(pal.ink_faint)
                                                .child("暂无执行历史，运行 SQL 或 Python 后自动归档至此"),
                                        )
                                    })
                                    .children(items.into_iter().enumerate().map(|(i, it)| {
                                        let is_sql = it.mode == "sql";
                                        let code_load = it.code.clone();
                                        let code_run = it.code.clone();
                                        let preview: String = it
                                            .code
                                            .lines()
                                            .map(str::trim)
                                            .filter(|l| !l.is_empty())
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                            .chars()
                                            .take(96)
                                            .collect();
                                        let id_star = it.id;
                                        let id_del = it.id;
                                        let warm = format_warm_time(it.created_ts);
                                        let pinned = it.pinned;

                                        div()
                                            .id(("ch-hist-row", i))
                                            .cursor_pointer()
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(6.5))
                                            .bg(pal.surface)
                                            .border_1()
                                            .border_color(pal.hairline)
                                            .hover(|s| {
                                                s.bg(pal.surface_hover)
                                                    .border_color(pal.accent_border)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                let mode = if is_sql {
                                                    CodeChamberMode::Sql
                                                } else {
                                                    CodeChamberMode::Python
                                                };
                                                this.open_sheet_code_chamber(
                                                    mode,
                                                    Some(code_load.clone()),
                                                    win,
                                                    cx,
                                                );
                                                this.sheet.chamber.active_panel = None;
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .size(px(6.0))
                                                            .flex_shrink_0()
                                                            .rounded_full()
                                                            .bg(if it.ok {
                                                                pal.jade_ok
                                                            } else {
                                                                pal.cinnabar_danger
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px(px(4.5))
                                                            .py(px(0.5))
                                                            .rounded(px(4.0))
                                                            .bg(if is_sql {
                                                                pal.accent_soft
                                                            } else {
                                                                pal.pulse_soft
                                                            })
                                                            .font_family(mono_font_family())
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(if is_sql {
                                                                pal.accent
                                                            } else {
                                                                pal.pulse
                                                            })
                                                            .child(if is_sql { "SQL" } else { "PY" }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .font_family(mono_font_family())
                                                            .text_size(px(10.5))
                                                            .text_color(pal.ink_primary)
                                                            .child(preview),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .child(
                                                        div()
                                                            .font_features(tabular_nums())
                                                            .text_size(px(9.5))
                                                            .text_color(pal.ink_faint)
                                                            .child(format!(
                                                                "{} · {}ms",
                                                                warm, it.elapsed_ms
                                                            )),
                                                    )
                                                    // 一键复跑
                                                    .child(
                                                        div()
                                                            .id(("ch-hist-run", i))
                                                            .cursor_pointer()
                                                            .size(px(20.0))
                                                            .rounded(px(4.5))
                                                            .hover(|s| s.bg(pal.jade_soft))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .tooltip(|w, cx| {
                                                                Tooltip::new("载入并立即复跑")
                                                                    .build(w, cx)
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    cx.stop_propagation();
                                                                    let mode = if is_sql {
                                                                        CodeChamberMode::Sql
                                                                    } else {
                                                                        CodeChamberMode::Python
                                                                    };
                                                                    this.open_sheet_code_chamber(
                                                                        mode,
                                                                        Some(code_run.clone()),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                    this.sheet.chamber.active_panel =
                                                                        None;
                                                                    this.run_active_code_editor(
                                                                        win, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(vec_icon(
                                                                IconName::Play,
                                                                10.0,
                                                                pal.jade_ok,
                                                            )),
                                                    )
                                                    // 星标收藏
                                                    .child(
                                                        div()
                                                            .id(("ch-hist-star", i))
                                                            .cursor_pointer()
                                                            .size(px(20.0))
                                                            .rounded(px(4.5))
                                                            .hover(|s| s.bg(pal.amber_soft))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .tooltip(move |w, cx| {
                                                                Tooltip::new(if pinned {
                                                                    "取消星标"
                                                                } else {
                                                                    "星标收藏（永久保留不裁剪）"
                                                                })
                                                                .build(w, cx)
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    let k = this.kernel.clone();
                                                                    cx.spawn(async move |this, cx| {
                                                                        if let Ok(list) = k
                                                                            .toggle_pin_code_run_and_list(
                                                                                id_star,
                                                                            )
                                                                            .await
                                                                        {
                                                                            let _ = this.update(
                                                                                cx,
                                                                                |this, cx| {
                                                                                    this.sheet
                                                                                        .chamber
                                                                                        .history_items =
                                                                                        list;
                                                                                    cx.notify();
                                                                                },
                                                                            );
                                                                        }
                                                                    })
                                                                    .detach();
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(vec_icon(
                                                                IconName::Star,
                                                                10.0,
                                                                if pinned {
                                                                    pal.amber_warn
                                                                } else {
                                                                    pal.ink_faint
                                                                },
                                                            )),
                                                    )
                                                    // 删除单条
                                                    .child(
                                                        div()
                                                            .id(("ch-hist-del", i))
                                                            .cursor_pointer()
                                                            .size(px(20.0))
                                                            .rounded(px(4.5))
                                                            .hover(|s| s.bg(pal.cinnabar_soft))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    let k = this.kernel.clone();
                                                                    cx.spawn(async move |this, cx| {
                                                                        if let Ok(list) = k
                                                                            .delete_code_run_and_list(
                                                                                id_del,
                                                                            )
                                                                            .await
                                                                        {
                                                                            let _ = this.update(
                                                                                cx,
                                                                                |this, cx| {
                                                                                    this.sheet
                                                                                        .chamber
                                                                                        .history_items =
                                                                                        list;
                                                                                    cx.notify();
                                                                                },
                                                                            );
                                                                        }
                                                                    })
                                                                    .detach();
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(vec_icon(
                                                                IconName::Trash,
                                                                10.0,
                                                                pal.ink_faint,
                                                            )),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            ChamberSubPanel::Materialize => {
                let as_view = self.sheet.chamber.materialize_as_view;
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(2.0))
                            .rounded(px(6.5))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("ch-mat-kind-table")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(if !as_view {
                                        pal.accent_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(if !as_view {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if !as_view {
                                        pal.accent
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sheet.chamber.materialize_as_view = false;
                                        cx.notify();
                                    }))
                                    .child("物理表"),
                            )
                            .child(
                                div()
                                    .id("ch-mat-kind-view")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(if as_view {
                                        pal.pulse_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(if as_view {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if as_view {
                                        pal.pulse
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sheet.chamber.materialize_as_view = true;
                                        cx.notify();
                                    }))
                                    .child("SQL 视图"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.0))
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(6.5))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .flex()
                            .items_center()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.sheet.chamber.materialize_name_input)
                                        .appearance(false)
                                        .cleanable(false),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("ch-mat-commit")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(11.0))
                            .rounded(px(6.5))
                            .bg(pal.jade_ok)
                            .hover(|s| s.opacity(0.92))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.jade_fg)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.commit_materialize_sql(win, cx);
                            }))
                            .child(vec_icon(IconName::Check, 11.0, pal.jade_fg))
                            .child(if as_view { "生成视图" } else { "物化建表" }),
                    )
                    .into_any_element()
            }
            ChamberSubPanel::Recipes => {
                let recipes: Vec<ProceduralSkill> = self
                    .snapshot
                    .procedural_skills
                    .iter()
                    .filter(|s| s.kind == SkillKind::PythonRecipe)
                    .cloned()
                    .collect();
                div()
                    .w_full()
                    .max_h(px(120.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("ch-recipes-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when(recipes.is_empty(), |d| {
                                d.child(
                                    div()
                                        .w_full()
                                        .py(px(14.0))
                                        .text_size(px(11.0))
                                        .text_color(pal.ink_faint)
                                        .child("尚未保存 0-Token Python 配方。写好常用清洗脚本后点击「存为配方」，后续可一键复跑且不耗 Token。"),
                                )
                            })
                            .children(recipes.into_iter().enumerate().map(|(i, sk)| {
                                let code_load = sk.prompt_template.clone();
                                let code_run = sk.prompt_template.clone();
                                let trig = sk.trigger.clone();
                                div()
                                    .id(("ch-recipe-card", i))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(6.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.bg(pal.surface_hover)
                                            .border_color(pal.accent_border)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.sheet.python_editor.update(cx, |ed, cx| {
                                            ed.set_value(code_load.clone(), win, cx);
                                            ed.focus(win, cx);
                                        });
                                        this.sheet.chamber.active_panel = None;
                                        this.show_ephemeral_toast(
                                            format!("已载入配方「{}」", trig),
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.0))
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.pulse)
                                                    .child(sk.trigger),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(sk.description),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("ch-recipe-run", i))
                                            .cursor_pointer()
                                            .size(px(22.0))
                                            .rounded(px(5.0))
                                            .bg(pal.jade_soft)
                                            .hover(|s| s.bg(pal.jade_ok.opacity(0.28)))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .tooltip(|w, cx| {
                                                Tooltip::new("载入并立即运行此 0-Token 配方")
                                                    .build(w, cx)
                                            })
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                cx.stop_propagation();
                                                this.sheet.python_editor.update(cx, |ed, cx| {
                                                    ed.set_value(code_run.clone(), win, cx);
                                                });
                                                this.sheet.chamber.active_panel = None;
                                                this.run_python_editor_contents(win, cx);
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(vec_icon(IconName::Play, 10.5, pal.jade_ok)),
                                    )
                            })),
                    )
                    .into_any_element()
            }
            ChamberSubPanel::SaveRecipe => div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(172.0))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(6.5))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .flex()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.sheet.chamber.recipe_trigger_input)
                                    .appearance(false)
                                    .cleanable(false),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(180.0))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(6.5))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .flex()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.sheet.chamber.recipe_desc_input)
                                    .appearance(false)
                                    .cleanable(false),
                            ),
                        ),
                )
                .child(
                    div()
                        .id("ch-recipe-save-ok")
                        .cursor_pointer()
                        .h(px(26.0))
                        .px(px(11.0))
                        .rounded(px(6.5))
                        .bg(pal.jade_ok)
                        .hover(|s| s.opacity(0.92))
                        .flex()
                        .items_center()
                        .gap(px(4.5))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.jade_fg)
                        .on_click(cx.listener(|this, _, win, cx| {
                            this.commit_save_python_recipe(win, cx);
                        }))
                        .child(vec_icon(IconName::Save, 11.0, pal.jade_fg))
                        .child("保存配方"),
                )
                .into_any_element(),
        };

        Some(
            div()
                .w_full()
                .flex_shrink_0()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(pal.surface_subtle)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(ts.micro)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.ink_secondary)
                                .child(match panel {
                                    ChamberSubPanel::Templates => {
                                        if is_py {
                                            "RustPython 快捷剧本模板（自动适配当前表）"
                                        } else {
                                            "DuckDB SQL 快捷分析模板（自动适配当前表与真实列）"
                                        }
                                    }
                                    ChamberSubPanel::History => "SQL / Python 持久化运行历史",
                                    ChamberSubPanel::Materialize => {
                                        "将当前查询结果物化为新物理表或 SQL 视图"
                                    }
                                    ChamberSubPanel::Recipes => "本地 0-Token Python 配方库",
                                    ChamberSubPanel::SaveRecipe => {
                                        "将当前 Python 剧本存为可复用 0-Token 配方"
                                    }
                                }),
                        )
                        .child(
                            div()
                                .id("ch-drawer-close")
                                .cursor_pointer()
                                .size(px(18.0))
                                .rounded(px(4.5))
                                .hover(|s| s.bg(pal.surface_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sheet.chamber.active_panel = None;
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                        ),
                )
                .child(body),
        )
    }
}

#[cfg(test)]
mod tests {
    use aurry_proto::{SensitivityLevel, SheetColumn, TableRef};

    use super::{
        build_ai_fix_sql_prompt, build_materialize_sql, build_python_templates, build_sql_templates,
    };

    #[test]
    fn materialize_sql_wraps_queries_safely_and_rejects_ddl() {
        let tbl = build_materialize_sql(
            "  -- 分组汇总\n  SELECT dept, SUM(amt) FROM \"orders\";  ",
            "部门汇总\"2026",
            false,
        )
        .unwrap();
        assert!(tbl.starts_with("CREATE OR REPLACE TABLE \"部门汇总\"\"2026\" AS"));
        assert!(tbl.contains("SELECT dept, SUM(amt) FROM \"orders\""));
        assert!(!tbl.contains(";;"));

        let vw = build_materialize_sql("WITH cte AS (SELECT 1) SELECT * FROM cte;", "v_one", true)
            .unwrap();
        assert!(vw.starts_with("CREATE OR REPLACE VIEW \"v_one\" AS"));

        assert!(build_materialize_sql("DROP TABLE foo;", "x", false).is_err());
        assert!(build_materialize_sql("SELECT 1", "   ", false).is_err());
    }

    #[test]
    fn context_aware_templates_interpolate_real_table_and_columns() {
        let tref = TableRef {
            catalog: "memory".into(),
            schema: "main".into(),
            name: "2026预算台账".into(),
            is_view: false,
            is_external: false,
        };
        let cols = vec![
            SheetColumn {
                name: "部门名称".into(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: SensitivityLevel::Public,
            },
            SheetColumn {
                name: "预算金额".into(),
                data_type: "DOUBLE".into(),
                is_numeric: true,
                sensitivity: SensitivityLevel::Public,
            },
        ];
        let sql_tpls = build_sql_templates(Some(&tref), &cols);
        assert!(sql_tpls.len() >= 5);
        assert!(sql_tpls[0].2.contains("\"部门名称\""));
        assert!(sql_tpls[0].2.contains("SUM(\"预算金额\")"));

        let py_tpls = build_python_templates(Some(&tref), &cols);
        assert!(py_tpls.len() >= 4);
        assert!(py_tpls.iter().all(|(_, _, code)| code.contains("aurry.")));
        assert!(py_tpls[0].2.contains("2026预算台账"));

        let fix_prompt = build_ai_fix_sql_prompt("SELECT * FROM bad_tbl", "Binder Error", Some(&tref));
        assert!(fix_prompt.contains("Binder Error"));
        assert!(fix_prompt.contains("2026预算台账"));
    }
}
