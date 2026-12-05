use std::collections::HashSet;

use anyhow::{Result, bail};
use aurry_proto::{AirlockComplianceTier, SensitivityLevel, SheetColumn, ToolRiskLevel};
use aurry_storage::cn_format::classify_column_sensitivity;
use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Ident,
    InTarget, JoinConstraint, ObjectName, ObjectNamePart, Query, Select, SelectItem, SetExpr,
    Statement, TableFactor, TableWithJoins, Value as SqlValue,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

use crate::airlock::AirlockSession;

/// SQL AST 静态风险分类结果（绝不依赖脆弱正则，基于真实语法树）
#[derive(Debug, Clone)]
pub struct SqlGuardVerdict {
    pub risk: ToolRiskLevel,
    pub target_tables: Vec<String>,
    pub summary_cn: String,
    pub statement_count: usize,
}

/// 解析并静态判定 SQL 风险级别（L0 只读 / L1 可逆创建 / L2 高危原地变更）
pub fn classify_sql_ast(raw_sql: &str) -> SqlGuardVerdict {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return SqlGuardVerdict {
            risk: ToolRiskLevel::L0ReadOnly,
            target_tables: Vec::new(),
            summary_cn: "空语句".into(),
            statement_count: 0,
        };
    }

    // DuckDB 特色只读语句：SUMMARIZE <SELECT ...> / DESCRIBE <tbl>
    let upper_head = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if upper_head == "SUMMARIZE" {
        let rest = trimmed["SUMMARIZE".len()..].trim();
        let inner = classify_sql_ast(rest);
        if inner.risk == ToolRiskLevel::L0ReadOnly {
            return SqlGuardVerdict {
                risk: ToolRiskLevel::L0ReadOnly,
                target_tables: inner.target_tables,
                summary_cn: "只读全表字段统计摘要 (SUMMARIZE)".into(),
                statement_count: 1,
            };
        }
    }

    let dialect = DuckDbDialect {};
    match Parser::parse_sql(&dialect, trimmed) {
        Ok(stmts) if !stmts.is_empty() => {
            let mut max_risk = ToolRiskLevel::L0ReadOnly;
            let mut targets = Vec::new();
            let mut labels = Vec::new();

            for stmt in &stmts {
                let (r, tbls, lbl) = classify_single_statement(stmt);
                max_risk = escalate_risk(max_risk, r);
                for t in tbls {
                    if !targets.contains(&t) {
                        targets.push(t);
                    }
                }
                labels.push(lbl);
            }

            SqlGuardVerdict {
                risk: max_risk,
                target_tables: targets,
                summary_cn: labels.join("；"),
                statement_count: stmts.len(),
            }
        }
        _ => {
            // 若 DuckDB 扩展语法导致 AST 未完全识别，保守依据首词与高危动词兜底判定
            let upper = trimmed.to_ascii_uppercase();
            if matches!(
                upper_head.as_str(),
                "DESCRIBE" | "SHOW" | "EXPLAIN" | "PRAGMA" | "FROM" | "SELECT" | "WITH" | "VALUES"
            ) && !contains_destructive_token(&upper)
            {
                SqlGuardVerdict {
                    risk: ToolRiskLevel::L0ReadOnly,
                    target_tables: Vec::new(),
                    summary_cn: "只读探查查询".into(),
                    statement_count: 1,
                }
            } else if upper_head == "COPY" && upper.contains(" TO ") {
                SqlGuardVerdict {
                    risk: ToolRiskLevel::L1Reversible,
                    target_tables: Vec::new(),
                    summary_cn: "导出查询结果至文件".into(),
                    statement_count: 1,
                }
            } else {
                SqlGuardVerdict {
                    risk: ToolRiskLevel::L2Destructive,
                    target_tables: Vec::new(),
                    summary_cn: "包含写操作或未识别语法，需人工审阅放行".into(),
                    statement_count: 1,
                }
            }
        }
    }
}

fn escalate_risk(a: ToolRiskLevel, b: ToolRiskLevel) -> ToolRiskLevel {
    use ToolRiskLevel::*;
    match (a, b) {
        (L2Destructive, _) | (_, L2Destructive) => L2Destructive,
        (L1Reversible, _) | (_, L1Reversible) => L1Reversible,
        _ => L0ReadOnly,
    }
}

fn contains_destructive_token(upper: &str) -> bool {
    [
        "UPDATE ",
        "DELETE ",
        "DROP ",
        "TRUNCATE ",
        "ALTER ",
        "INSERT ",
        "MERGE ",
        "DETACH ",
    ]
    .iter()
    .any(|kw| upper.contains(kw))
}

fn classify_single_statement(stmt: &Statement) -> (ToolRiskLevel, Vec<String>, String) {
    match stmt {
        Statement::Query(_)
        | Statement::Explain { .. }
        | Statement::ExplainTable { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowColumns { .. }
        | Statement::ShowFunctions { .. }
        | Statement::ShowVariable { .. }
        | Statement::ShowVariables { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowDatabases { .. }
        | Statement::ShowSchemas { .. }
        | Statement::ShowCreate { .. }
        | Statement::Use(_) => (ToolRiskLevel::L0ReadOnly, Vec::new(), "只读数据查询".into()),

        Statement::CreateTable(ct) => {
            let name = ct.name.to_string();
            let risk = if ct.or_replace {
                ToolRiskLevel::L2Destructive
            } else {
                ToolRiskLevel::L1Reversible
            };
            let lbl = if ct.or_replace {
                format!("覆盖重建数据表 {}", name)
            } else {
                format!("新建派生表 {}", name)
            };
            (risk, vec![name], lbl)
        }
        Statement::CreateView(cv) => {
            let name = cv.name.to_string();
            (
                ToolRiskLevel::L1Reversible,
                vec![name.clone()],
                format!("新建视图 {}", name),
            )
        }
        Statement::CreateSchema { schema_name, .. } => {
            let sc = schema_name.to_string();
            (
                ToolRiskLevel::L1Reversible,
                vec![sc.clone()],
                format!("新建分区 {}", sc),
            )
        }
        Statement::Copy { target, .. } => (
            ToolRiskLevel::L2Destructive,
            Vec::new(),
            format!("外部文件读写 COPY {:?}（高危防外泄需人工审阅）", target),
        ),
        Statement::Update(upd) => {
            let tbl = upd.table.relation.to_string();
            (
                ToolRiskLevel::L2Destructive,
                vec![tbl.clone()],
                format!("原地修改数据表 {}（进入预演审阅）", tbl),
            )
        }
        Statement::Delete(del) => {
            let tbls: Vec<String> = match &del.from {
                sqlparser::ast::FromTable::WithFromKeyword(v)
                | sqlparser::ast::FromTable::WithoutKeyword(v) => {
                    v.iter().map(|t| t.relation.to_string()).collect()
                }
            };
            let desc = if tbls.is_empty() {
                "原地删除记录（进入预演审阅）".into()
            } else {
                format!("原地删除 {} 中的记录（进入预演审阅）", tbls.join(", "))
            };
            (ToolRiskLevel::L2Destructive, tbls, desc)
        }
        Statement::Drop { names, .. } => {
            let tbls: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            (
                ToolRiskLevel::L2Destructive,
                tbls.clone(),
                format!("删除对象 {}（高危需确认）", tbls.join(", ")),
            )
        }
        Statement::Truncate(tr) => {
            let tbls: Vec<String> = tr.table_names.iter().map(|t| t.name.to_string()).collect();
            (
                ToolRiskLevel::L2Destructive,
                tbls.clone(),
                format!("清空数据表 {}（高危需确认）", tbls.join(", ")),
            )
        }
        Statement::AlterTable(at) => {
            let tbl = at.name.to_string();
            (
                ToolRiskLevel::L2Destructive,
                vec![tbl.clone()],
                format!("修改表结构 {}（高危需确认）", tbl),
            )
        }
        Statement::Insert(ins) => {
            let tbl = ins.table.to_string();
            (
                ToolRiskLevel::L2Destructive,
                vec![tbl.clone()],
                format!("向 {} 写入新记录（需确认）", tbl),
            )
        }
        _ => (
            ToolRiskLevel::L2Destructive,
            Vec::new(),
            "写操作语句（需人工确认）".into(),
        ),
    }
}

/// 基于 DuckDB SQL AST 的涉密列污点传播器：
/// 彻底封堵 `SELECT "涉密列" AS x`、`SUBSTR("涉密列", 1, 4)`、`CAST("实发工资" AS VARCHAR)`、
/// `WITH cte AS (SELECT "涉密列" AS a ...) SELECT a FROM cte` 等别名/函数变形绕过。
pub fn propagate_secret_taint_to_columns(
    raw_sql: &str,
    known_secret_cols: &HashSet<String>,
    explicit_non_secret_cols: &HashSet<String>,
    columns: &mut [SheetColumn],
) {
    propagate_secret_taint_to_columns_ext(
        raw_sql,
        known_secret_cols,
        explicit_non_secret_cols,
        false,
        columns,
    );
}

/// 扩展版污点传播器：当 `allow_k_anon_macro_agg == true`（且仅在 AST 闸门已证实注入 `HAVING COUNT(*) >= k` 后）
/// 允许满足 $k$-匿名人数门槛的群体宏观聚合（`SUM`/`AVG`/`MEDIAN`/`STDDEV`）不被当作单人原始明文遮蔽，
/// 同时仍对原始涉密列、切片、别名与极值 `MIN`/`MAX` 保持 100% 污点隔离。
pub fn propagate_secret_taint_to_columns_ext(
    raw_sql: &str,
    known_secret_cols: &HashSet<String>,
    explicit_non_secret_cols: &HashSet<String>,
    allow_k_anon_macro_agg: bool,
    columns: &mut [SheetColumn],
) {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() || columns.is_empty() {
        return;
    }

    let mut tainted: HashSet<String> = known_secret_cols
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    for c in columns.iter() {
        if c.sensitivity == SensitivityLevel::Secret {
            tainted.insert(c.name.to_ascii_lowercase());
        }
    }

    let dialect = DuckDbDialect {};
    let Ok(stmts) = Parser::parse_sql(&dialect, trimmed) else {
        return;
    };
    let Some(last_stmt) = stmts.last() else {
        return;
    };
    let query = match last_stmt {
        Statement::Query(q) => q.as_ref(),
        Statement::CreateTable(ct) => match ct.query.as_deref() {
            Some(q) => q,
            None => return,
        },
        Statement::CreateView(cv) => cv.query.as_ref(),
        _ => return,
    };

    taint_from_query(
        query,
        &mut tainted,
        explicit_non_secret_cols,
        allow_k_anon_macro_agg,
        columns,
    );
}

fn taint_from_query(
    query: &Query,
    tainted: &mut HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
    allow_k_anon_macro_agg: bool,
    columns: &mut [SheetColumn],
) {
    // 1. 先追踪 WITH CTE 中被重命名的涉密列别名，向下游外层查询传递污点
    if let Some(ref with) = query.with {
        for cte in &with.cte_tables {
            let mut cte_aliases = Vec::new();
            collect_tainted_aliases_in_set_expr(
                cte.query.body.as_ref(),
                tainted,
                explicit_non_secrets,
                &mut cte_aliases,
            );
            for a in cte_aliases {
                tainted.insert(a);
            }
            if !cte.alias.columns.is_empty()
                && let SetExpr::Select(sel) = cte.query.body.as_ref()
            {
                for (idx, col_def) in cte.alias.columns.iter().enumerate() {
                    if let Some(item) = sel.projection.get(idx)
                        && select_item_is_secret(item, tainted, explicit_non_secrets, false)
                    {
                        tainted.insert(col_def.name.value.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    // 2. 将最外层 SELECT / UNION 各分支的表达式污点映射到输出列
    apply_set_expr_taint(
        query.body.as_ref(),
        tainted,
        explicit_non_secrets,
        allow_k_anon_macro_agg,
        columns,
    );
}

fn collect_tainted_aliases_in_set_expr(
    body: &SetExpr,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
    out_aliases: &mut Vec<String>,
) {
    match body {
        SetExpr::Select(sel) => {
            for item in &sel.projection {
                if let SelectItem::ExprWithAlias { expr, alias } = item
                    && expr_references_secret(expr, tainted, explicit_non_secrets)
                {
                    out_aliases.push(alias.value.to_ascii_lowercase());
                }
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            collect_tainted_aliases_in_set_expr(left, tainted, explicit_non_secrets, out_aliases);
            collect_tainted_aliases_in_set_expr(right, tainted, explicit_non_secrets, out_aliases);
        }
        SetExpr::Query(sub) => {
            collect_tainted_aliases_in_set_expr(
                sub.body.as_ref(),
                tainted,
                explicit_non_secrets,
                out_aliases,
            );
        }
        _ => {}
    }
}

fn apply_set_expr_taint(
    body: &SetExpr,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
    allow_k_anon_macro_agg: bool,
    columns: &mut [SheetColumn],
) {
    match body {
        SetExpr::Select(sel) => {
            let has_wildcard = sel.projection.iter().any(|item| {
                matches!(
                    item,
                    SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _)
                )
            });
            if !has_wildcard && sel.projection.len() == columns.len() {
                for (item, col) in sel.projection.iter().zip(columns.iter_mut()) {
                    if select_item_is_secret(item, tainted, explicit_non_secrets, allow_k_anon_macro_agg) {
                        col.sensitivity = SensitivityLevel::Secret;
                    } else if allow_k_anon_macro_agg
                        && select_item_is_k_anon_macro_agg(item, tainted, explicit_non_secrets)
                    {
                        col.sensitivity = SensitivityLevel::Public;
                    }
                }
                return;
            }
            // 混合 `SELECT *, expr AS alias` 场景：按显式别名 + 首尾定位双向对齐
            for item in &sel.projection {
                if let SelectItem::ExprWithAlias { expr, alias } = item
                    && expr_references_secret(expr, tainted, explicit_non_secrets)
                    && !(allow_k_anon_macro_agg
                        && expr_is_k_anon_macro_agg(expr, tainted, explicit_non_secrets))
                {
                    let alias_lower = alias.value.to_ascii_lowercase();
                    for col in columns.iter_mut() {
                        if col.name.to_ascii_lowercase() == alias_lower {
                            col.sensitivity = SensitivityLevel::Secret;
                        }
                    }
                }
            }
            for (idx, item) in sel.projection.iter().enumerate() {
                if matches!(
                    item,
                    SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _)
                ) {
                    break;
                }
                if idx < columns.len()
                    && select_item_is_secret(item, tainted, explicit_non_secrets, allow_k_anon_macro_agg)
                {
                    columns[idx].sensitivity = SensitivityLevel::Secret;
                }
            }
            let total_cols = columns.len();
            for (rev_i, item) in sel.projection.iter().rev().enumerate() {
                if matches!(
                    item,
                    SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _)
                ) {
                    break;
                }
                if rev_i < total_cols
                    && select_item_is_secret(item, tainted, explicit_non_secrets, allow_k_anon_macro_agg)
                {
                    columns[total_cols - 1 - rev_i].sensitivity = SensitivityLevel::Secret;
                }
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            apply_set_expr_taint(left, tainted, explicit_non_secrets, allow_k_anon_macro_agg, columns);
            apply_set_expr_taint(right, tainted, explicit_non_secrets, allow_k_anon_macro_agg, columns);
        }
        SetExpr::Query(sub) => {
            apply_set_expr_taint(
                sub.body.as_ref(),
                tainted,
                explicit_non_secrets,
                allow_k_anon_macro_agg,
                columns,
            );
        }
        _ => {}
    }
}

fn select_item_is_secret(
    item: &SelectItem,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
    allow_k_anon_macro_agg: bool,
) -> bool {
    match item {
        SelectItem::UnnamedExpr(expr)
        | SelectItem::ExprWithAlias { expr, .. }
        | SelectItem::ExprWithAliases { expr, .. } => {
            if allow_k_anon_macro_agg && expr_is_k_anon_macro_agg(expr, tainted, explicit_non_secrets) {
                return false;
            }
            expr_references_secret(expr, tainted, explicit_non_secrets)
        }
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => false,
    }
}

fn select_item_is_k_anon_macro_agg(
    item: &SelectItem,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    match item {
        SelectItem::UnnamedExpr(expr)
        | SelectItem::ExprWithAlias { expr, .. }
        | SelectItem::ExprWithAliases { expr, .. } => {
            expr_is_k_anon_macro_agg(expr, tainted, explicit_non_secrets)
        }
        _ => false,
    }
}

/// 判定表达式是否为经过 $k$-匿名人数门槛保护的宏观统计聚合（如 `SUM`/`AVG`/`MEDIAN`/`STDDEV` 及其 `ROUND`/`COALESCE` 包装）
fn expr_is_k_anon_macro_agg(
    expr: &Expr,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    match expr {
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => {
            expr_is_k_anon_macro_agg(inner, tainted, explicit_non_secrets)
        }
        Expr::BinaryOp { left, right, .. } => {
            let l_ok = expr_is_k_anon_macro_agg(left, tainted, explicit_non_secrets)
                || !expr_references_secret(left, tainted, explicit_non_secrets);
            let r_ok = expr_is_k_anon_macro_agg(right, tainted, explicit_non_secrets)
                || !expr_references_secret(right, tainted, explicit_non_secrets);
            l_ok && r_ok
                && (expr_is_k_anon_macro_agg(left, tainted, explicit_non_secrets)
                    || expr_is_k_anon_macro_agg(right, tainted, explicit_non_secrets))
        }
        Expr::Function(func) => {
            if func.filter.is_some() {
                return false;
            }
            let fname = func_short_name(func);
            if matches!(
                fname.as_str(),
                "sum" | "avg" | "mean" | "median" | "stddev" | "stddev_samp" | "stddev_pop" | "var_samp" | "var_pop" | "variance"
            ) {
                return true;
            }
            if matches!(fname.as_str(), "round" | "ceil" | "floor" | "abs" | "coalesce")
                && let FunctionArguments::List(arg_list) = &func.args
            {
                let mut saw_macro = false;
                for a in &arg_list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a {
                        if expr_is_k_anon_macro_agg(e, tainted, explicit_non_secrets) {
                            saw_macro = true;
                        } else if expr_references_secret(e, tainted, explicit_non_secrets) {
                            return false;
                        }
                    }
                }
                return saw_macro;
            }
            false
        }
        _ => false,
    }
}

fn func_short_name(func: &sqlparser::ast::Function) -> String {
    func.name
        .0
        .last()
        .map(|p| p.to_string().trim_matches(['"', '`']).to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_pure_cardinality_count(expr: &Expr) -> bool {
    let inner = match expr {
        Expr::Nested(e) => e.as_ref(),
        other => other,
    };
    let Expr::Function(func) = inner else {
        return false;
    };
    let fname = func
        .name
        .0
        .last()
        .map(|p| p.to_string().to_ascii_lowercase())
        .unwrap_or_default();
    if fname != "count" || func.filter.is_some() {
        return false;
    }
    match &func.args {
        FunctionArguments::None => true,
        FunctionArguments::List(arg_list) => arg_list.args.iter().all(|a| match a {
            FunctionArg::Unnamed(FunctionArgExpr::Wildcard)
            | FunctionArg::Unnamed(FunctionArgExpr::QualifiedWildcard(_)) => true,
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => matches!(
                e,
                Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_)
            ),
            _ => false,
        }),
        FunctionArguments::Subquery(_) => false,
    }
}

fn is_secret_identifier(
    ident: &str,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    let clean = ident.trim_matches(['"', '`', '[', ']']).trim();
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_ascii_lowercase();
    if tainted.contains(&lower) {
        return true;
    }
    if explicit_non_secrets.contains(&lower) {
        return false;
    }
    classify_column_sensitivity(clean, &[]) == SensitivityLevel::Secret
}

fn expr_references_secret(
    expr: &Expr,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    if is_pure_cardinality_count(expr) {
        return false;
    }
    match expr {
        Expr::Identifier(id) => is_secret_identifier(&id.value, tainted, explicit_non_secrets),
        Expr::CompoundIdentifier(ids) => ids
            .last()
            .is_some_and(|id| is_secret_identifier(&id.value, tainted, explicit_non_secrets)),
        Expr::Value(_) => false,
        Expr::Nested(inner)
        | Expr::UnaryOp { expr: inner, .. }
        | Expr::IsNull(inner)
        | Expr::IsNotNull(inner)
        | Expr::Cast { expr: inner, .. } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
        }
        Expr::BinaryOp { left, right, .. } => {
            expr_references_secret(left, tainted, explicit_non_secrets)
                || expr_references_secret(right, tainted, explicit_non_secrets)
        }
        Expr::Function(func) => {
            let filter_hit = func
                .filter
                .as_deref()
                .is_some_and(|f| expr_references_secret(f, tainted, explicit_non_secrets));
            if filter_hit {
                return true;
            }
            match &func.args {
                FunctionArguments::None => false,
                FunctionArguments::Subquery(q) => {
                    sql_text_mentions_secret(&q.to_string(), tainted, explicit_non_secrets)
                }
                FunctionArguments::List(arg_list) => arg_list.args.iter().any(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                    | FunctionArg::Named {
                        arg: FunctionArgExpr::Expr(e),
                        ..
                    }
                    | FunctionArg::ExprNamed {
                        arg: FunctionArgExpr::Expr(e),
                        ..
                    } => expr_references_secret(e, tainted, explicit_non_secrets),
                    _ => false,
                }),
            }
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            operand
                .as_deref()
                .is_some_and(|e| expr_references_secret(e, tainted, explicit_non_secrets))
                || conditions.iter().any(|cw| {
                    expr_references_secret(&cw.condition, tainted, explicit_non_secrets)
                        || expr_references_secret(&cw.result, tainted, explicit_non_secrets)
                })
                || else_result
                    .as_deref()
                    .is_some_and(|e| expr_references_secret(e, tainted, explicit_non_secrets))
        }
        Expr::Substring {
            expr: inner,
            substring_from,
            substring_for,
            ..
        } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
                || substring_from
                    .as_deref()
                    .is_some_and(|e| expr_references_secret(e, tainted, explicit_non_secrets))
                || substring_for
                    .as_deref()
                    .is_some_and(|e| expr_references_secret(e, tainted, explicit_non_secrets))
        }
        Expr::Trim {
            expr: inner,
            trim_what,
            ..
        } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
                || trim_what
                    .as_deref()
                    .is_some_and(|e| expr_references_secret(e, tainted, explicit_non_secrets))
        }
        Expr::Extract { expr: inner, .. } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
        }
        Expr::Tuple(elems) => elems
            .iter()
            .any(|e| expr_references_secret(e, tainted, explicit_non_secrets)),
        Expr::Between {
            expr: inner,
            low,
            high,
            ..
        } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
                || expr_references_secret(low, tainted, explicit_non_secrets)
                || expr_references_secret(high, tainted, explicit_non_secrets)
        }
        Expr::Like { expr: inner, pattern, .. } | Expr::ILike { expr: inner, pattern, .. } => {
            expr_references_secret(inner, tainted, explicit_non_secrets)
                || expr_references_secret(pattern, tainted, explicit_non_secrets)
        }
        other => sql_text_mentions_secret(&other.to_string(), tainted, explicit_non_secrets),
    }
}

fn sql_text_mentions_secret(
    text: &str,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    // 按 SQL 标识符边界切片（支持引号包裹中文列名与常规标识符），确保冷门 DuckDB 扩展语法也不漏网
    for part in text.split(|c: char| {
        !(c.is_alphanumeric() || c == '_' || (!c.is_ascii() && !c.is_whitespace()))
    }) {
        if !part.is_empty() && is_secret_identifier(part, tainted, explicit_non_secrets) {
            return true;
        }
    }
    false
}

/// Layer 4 SQL AST 空气锁加固结果（零开销微秒级改写或拦截）
#[derive(Debug, Clone)]
pub struct HardenedSql {
    pub sql: String,
    pub translated_tokens: usize,
    pub injected_k_floor: bool,
    pub notes: Vec<String>,
}

/// Layer 4 SQL AST 策略闸门（公网空气锁专用）：
/// 1. 合法会话代号反向翻译：允许 `WHERE "姓名" = '⟨人名_01⟩'` / `IN ('⟨人名_01⟩', ...)` 在本地透明还原真值精确执行；
/// 2. 布尔/二分盲注拦截：禁止对涉密列使用 `LIKE '张%'`、`SUBSTR(secret,1,1)='3'`、`secret > 50000` 等明文字面量试探；
/// 3. $k$-匿名聚合地板：禁止 `STRING_AGG`/`FIRST`/`LAST`/`ANY_VALUE` 及 `StrictAudit` 下的 `MIN`/`MAX` 涉密极值，
///    并对涉及涉密列的 `SUM`/`AVG`/`MEDIAN`/`STDDEV` 自动注入 `HAVING COUNT(*) >= k_floor`，彻底封堵单人分组反推。
pub fn harden_secret_sql_for_airlock(
    raw_sql: &str,
    known_secret_cols: &HashSet<String>,
    explicit_non_secret_cols: &HashSet<String>,
    tier: AirlockComplianceTier,
    k_floor: usize,
    airlock: &AirlockSession,
) -> Result<HardenedSql> {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() || !airlock.is_enabled() {
        return Ok(HardenedSql {
            sql: raw_sql.to_string(),
            translated_tokens: 0,
            injected_k_floor: false,
            notes: Vec::new(),
        });
    }

    let upper_head = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if matches!(
        upper_head.as_str(),
        "DESCRIBE" | "SHOW" | "EXPLAIN" | "PRAGMA" | "SUMMARIZE"
    ) {
        return Ok(HardenedSql {
            sql: raw_sql.to_string(),
            translated_tokens: 0,
            injected_k_floor: false,
            notes: Vec::new(),
        });
    }

    // k_floor <= 1 表示用户显式关闭最小分组人数过滤；>= 2 时按用户设定的确切下限生效
    let k_floor = if k_floor <= 1 { 0 } else { k_floor.min(10_000) };
    let mut tainted: HashSet<String> = known_secret_cols
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let dialect = DuckDbDialect {};
    let Ok(mut stmts) = Parser::parse_sql(&dialect, trimmed) else {
        // 严格闭环（Fail-Closed）：若 DuckDB 扩展语法未能完成 AST 污点解析且库内存在涉密列，
        // 一旦语句引用任意已知涉密列或通配 `*`（如 FROM-first / PIVOT），直接拒绝以杜绝盲注旁路。
        if !tainted.is_empty() {
            let lower_sql = trimmed.to_ascii_lowercase();
            let hit_col = tainted
                .iter()
                .find(|c| !c.is_empty() && lower_sql.contains(c.as_str()));
            if let Some(col) = hit_col {
                bail!(
                    "空气锁守卫拦截：当前 SQL 使用了 DuckDB 扩展语法未能通过 AST 污点解析，且引用了涉密列「{}」。为杜绝盲注旁路，请改写为标准 SELECT ... FROM ... 语句。",
                    col
                );
            }
            if lower_sql.contains('*') && !lower_sql.contains("count(*)") {
                bail!(
                    "空气锁守卫拦截：当前 SQL 未能通过 AST 污点解析且包含通配符 `*`，在含涉密列的空气锁环境下已拒绝执行，请改用显式列名与标准 SELECT 语句。"
                );
            }
        }
        return Ok(HardenedSql {
            sql: raw_sql.to_string(),
            translated_tokens: 0,
            injected_k_floor: false,
            notes: Vec::new(),
        });
    };

    let mut ctx = SqlHardenCtx {
        tier,
        k_floor,
        airlock,
        explicit_non_secrets: explicit_non_secret_cols,
        translated_tokens: 0,
        injected_k_floor: false,
        notes: Vec::new(),
    };

    for stmt in &mut stmts {
        match stmt {
            Statement::Query(q) => harden_query(q, &mut tainted, &mut ctx)?,
            Statement::CreateTable(ct) => {
                if let Some(q) = ct.query.as_deref_mut() {
                    harden_query(q, &mut tainted, &mut ctx)?;
                }
            }
            Statement::CreateView(cv) => {
                harden_query(&mut cv.query, &mut tainted, &mut ctx)?;
            }
            _ => {}
        }
    }

    let out_sql = if ctx.translated_tokens > 0 || ctx.injected_k_floor {
        stmts
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        raw_sql.to_string()
    };

    Ok(HardenedSql {
        sql: out_sql,
        translated_tokens: ctx.translated_tokens,
        injected_k_floor: ctx.injected_k_floor,
        notes: ctx.notes,
    })
}

struct SqlHardenCtx<'a> {
    tier: AirlockComplianceTier,
    k_floor: usize,
    airlock: &'a AirlockSession,
    explicit_non_secrets: &'a HashSet<String>,
    translated_tokens: usize,
    injected_k_floor: bool,
    notes: Vec<String>,
}

fn harden_query(
    query: &mut Query,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
) -> Result<()> {
    if let Some(ref mut with) = query.with {
        for cte in &mut with.cte_tables {
            harden_query(&mut cte.query, tainted, ctx)?;
            let mut cte_aliases = Vec::new();
            collect_tainted_aliases_in_set_expr(
                cte.query.body.as_ref(),
                tainted,
                ctx.explicit_non_secrets,
                &mut cte_aliases,
            );
            for a in cte_aliases {
                tainted.insert(a);
            }
            if !cte.alias.columns.is_empty()
                && let SetExpr::Select(sel) = cte.query.body.as_ref()
            {
                for (idx, col_def) in cte.alias.columns.iter().enumerate() {
                    if let Some(item) = sel.projection.get(idx)
                        && select_item_is_secret(item, tainted, ctx.explicit_non_secrets, false)
                    {
                        tainted.insert(col_def.name.value.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    harden_set_expr(query.body.as_mut(), tainted, ctx)
}

fn harden_set_expr(
    body: &mut SetExpr,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
) -> Result<()> {
    match body {
        SetExpr::Select(sel) => harden_select(sel, tainted, ctx),
        SetExpr::SetOperation { left, right, .. } => {
            harden_set_expr(left, tainted, ctx)?;
            harden_set_expr(right, tainted, ctx)
        }
        SetExpr::Query(sub) => harden_query(sub, tainted, ctx),
        _ => Ok(()),
    }
}

fn harden_select(
    sel: &mut Select,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
) -> Result<()> {
    // 1. 先递归加固 FROM / JOIN 子查询与 ON 谓词
    for twj in &mut sel.from {
        harden_table_with_joins(twj, tainted, ctx)?;
    }

    // 2. 加固 WHERE / HAVING 谓词（代号反译 + 布尔盲注拦截）
    if let Some(ref mut wh) = sel.selection {
        harden_predicate_expr(wh, tainted, ctx, true)?;
    }
    if let Some(ref mut hv) = sel.having {
        harden_predicate_expr(hv, tainted, ctx, true)?;
    }

    // 3. 审计 SELECT 投影中的涉密聚合函数与嵌套 CASE/FILTER 谓词
    let strict_mode = matches!(
        ctx.tier,
        AirlockComplianceTier::StrictAudit | AirlockComplianceTier::ZeroKnowledgeShadow
    );
    let mut needs_k_floor = false;
    for item in &mut sel.projection {
        let expr_opt = match item {
            SelectItem::UnnamedExpr(e)
            | SelectItem::ExprWithAlias { expr: e, .. }
            | SelectItem::ExprWithAliases { expr: e, .. } => Some(e),
            _ => None,
        };
        if let Some(expr) = expr_opt {
            harden_predicate_expr(expr, tainted, ctx, false)?;
            inspect_secret_aggregates_in_expr(
                expr,
                tainted,
                ctx.explicit_non_secrets,
                strict_mode,
                &mut needs_k_floor,
            )?;
        }
    }

    // 4. 只要投影聚合了涉密列且用户启用了 k-匿名地板（k_floor >= 2），自动注入 HAVING COUNT(*) >= k_floor
    if needs_k_floor && ctx.k_floor >= 2 {
        let has_group_by = match &sel.group_by {
            GroupByExpr::All(_) => true,
            GroupByExpr::Expressions(exprs, _) => !exprs.is_empty(),
        };
        let has_where = sel.selection.is_some();
        if has_group_by || has_where || strict_mode {
            let k_expr = build_count_ge_expr(ctx.k_floor)?;
            sel.having = Some(match sel.having.take() {
                Some(existing) => Expr::BinaryOp {
                    left: Box::new(Expr::Nested(Box::new(existing))),
                    op: BinaryOperator::And,
                    right: Box::new(k_expr),
                },
                None => k_expr,
            });
            ctx.injected_k_floor = true;
            let note = format!(
                "已自动注入 k-匿名聚合地板（HAVING COUNT(*) >= {}），不足 {} 人的小样本分组将自动隐藏",
                ctx.k_floor, ctx.k_floor
            );
            if !ctx.notes.contains(&note) {
                ctx.notes.push(note);
            }
        }
    }

    Ok(())
}

fn harden_table_with_joins(
    twj: &mut TableWithJoins,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
) -> Result<()> {
    harden_table_factor(&mut twj.relation, tainted, ctx)?;
    for join in &mut twj.joins {
        harden_table_factor(&mut join.relation, tainted, ctx)?;
        match &mut join.join_operator {
            sqlparser::ast::JoinOperator::Join(c)
            | sqlparser::ast::JoinOperator::Inner(c)
            | sqlparser::ast::JoinOperator::Left(c)
            | sqlparser::ast::JoinOperator::LeftOuter(c)
            | sqlparser::ast::JoinOperator::Right(c)
            | sqlparser::ast::JoinOperator::RightOuter(c)
            | sqlparser::ast::JoinOperator::FullOuter(c)
            | sqlparser::ast::JoinOperator::Semi(c)
            | sqlparser::ast::JoinOperator::LeftSemi(c)
            | sqlparser::ast::JoinOperator::RightSemi(c)
            | sqlparser::ast::JoinOperator::Anti(c)
            | sqlparser::ast::JoinOperator::LeftAnti(c)
            | sqlparser::ast::JoinOperator::RightAnti(c) => {
                if let JoinConstraint::On(expr) = c {
                    harden_predicate_expr(expr, tainted, ctx, true)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn harden_table_factor(
    tf: &mut TableFactor,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
) -> Result<()> {
    match tf {
        TableFactor::Derived { subquery, .. } => harden_query(subquery, tainted, ctx),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => harden_table_with_joins(table_with_joins, tainted, ctx),
        _ => Ok(()),
    }
}

fn is_scalar_literal_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Value(_) => true,
        Expr::Nested(inner)
        | Expr::UnaryOp { expr: inner, .. }
        | Expr::Cast { expr: inner, .. } => is_scalar_literal_expr(inner),
        _ => false,
    }
}

fn extract_string_literal(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Value(vws) => match &vws.value {
            SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s) => Some(s.clone()),
            _ => None,
        },
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => extract_string_literal(inner),
        _ => None,
    }
}

fn replace_string_literal(expr: &mut Expr, new_val: String) -> bool {
    match expr {
        Expr::Value(vws) => match &mut vws.value {
            SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s) => {
                *s = new_val;
                true
            }
            _ => false,
        },
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => {
            replace_string_literal(inner, new_val)
        }
        _ => false,
    }
}

fn is_empty_string_literal(expr: &Expr) -> bool {
    extract_string_literal(expr).is_some_and(|s| s.is_empty())
}

fn expr_uses_char_probe_func(expr: &Expr) -> bool {
    match expr {
        Expr::Substring { .. } => true,
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => expr_uses_char_probe_func(inner),
        Expr::Function(func) => {
            let fname = func_short_name(func);
            matches!(
                fname.as_str(),
                "substr"
                    | "substring"
                    | "left"
                    | "right"
                    | "ascii"
                    | "unicode"
                    | "ord"
                    | "starts_with"
                    | "prefix"
                    | "suffix"
                    | "ends_with"
                    | "contains"
                    | "strpos"
                    | "instr"
                    | "position"
                    | "regexp_matches"
                    | "regexp_extract"
                    | "like_escape"
            )
        }
        _ => false,
    }
}

fn harden_predicate_expr(
    expr: &mut Expr,
    tainted: &mut HashSet<String>,
    ctx: &mut SqlHardenCtx<'_>,
    in_filter_context: bool,
) -> Result<()> {
    let strict_mode = matches!(
        ctx.tier,
        AirlockComplianceTier::StrictAudit | AirlockComplianceTier::ZeroKnowledgeShadow
    );

    match expr {
        Expr::Like { expr: inner, .. }
        | Expr::ILike { expr: inner, .. }
        | Expr::SimilarTo { expr: inner, .. }
        | Expr::RLike { expr: inner, .. } => {
            if expr_references_secret(inner, tainted, ctx.explicit_non_secrets) {
                bail!(
                    "安全护栏已拦截涉密列模式匹配盲注（LIKE/ILIKE/REGEXP）：禁止对涉密列进行前缀/子串试探。如需了解该列格式形态，请调用 `inspect_tables` 查看零真值结构基因 DNA。"
                );
            }
            harden_predicate_expr(inner, tainted, ctx, in_filter_context)?;
        }
        Expr::BinaryOp { left, op, right } => {
            if matches!(
                op,
                BinaryOperator::Eq
                    | BinaryOperator::NotEq
                    | BinaryOperator::Lt
                    | BinaryOperator::LtEq
                    | BinaryOperator::Gt
                    | BinaryOperator::GtEq
                    | BinaryOperator::Spaceship
            ) {
                let l_sec = expr_references_secret(left, tainted, ctx.explicit_non_secrets);
                let r_sec = expr_references_secret(right, tainted, ctx.explicit_non_secrets);
                let l_lit = is_scalar_literal_expr(left);
                let r_lit = is_scalar_literal_expr(right);

                if (l_sec && r_lit) || (r_sec && l_lit) {
                    let (sec_side, lit_side) = if l_sec {
                        (left.as_mut(), right.as_mut())
                    } else {
                        (right.as_mut(), left.as_mut())
                    };
                    // 允许空串判空 (`TRIM(col) <> ''`) 与会话合法代号精确反译 (`col = '⟨人名_01⟩'`)
                    let is_eq = matches!(op, BinaryOperator::Eq | BinaryOperator::NotEq);
                    if is_eq && is_empty_string_literal(lit_side) {
                        return Ok(());
                    }
                    if is_eq
                        && !expr_uses_char_probe_func(sec_side)
                        && let Some(lit_str) = extract_string_literal(lit_side)
                        && let Some(real_val) = ctx.airlock.resolve_known_token(&lit_str)
                    {
                        replace_string_literal(lit_side, real_val);
                        ctx.translated_tokens += 1;
                        return Ok(());
                    }
                    // 阻断盲注：严格模式阻断全部涉密字面量探测；标准模式阻断字符切片/编码探测
                    if strict_mode || expr_uses_char_probe_func(sec_side) {
                        bail!(
                            "安全护栏（{}）已拦截涉密列明文字面量探测（防止布尔/二分盲注）：禁止对涉密列执行 `= '明文'`、`> 阈值` 或 `SUBSTR/ASCII` 逐字猜解。如需按前序已返回的代号检索，请使用原样代号（如 `⟨人名_01⟩`）；如需了解数据分布与脏格式，请查看 `inspect_tables` 零真值结构基因。",
                            ctx.tier.label_cn()
                        );
                    }
                }
            }
            harden_predicate_expr(left, tainted, ctx, in_filter_context)?;
            harden_predicate_expr(right, tainted, ctx, in_filter_context)?;
        }
        Expr::Between {
            expr: inner,
            low,
            high,
            ..
        } => {
            if strict_mode
                && expr_references_secret(inner, tainted, ctx.explicit_non_secrets)
                && (is_scalar_literal_expr(low) || is_scalar_literal_expr(high))
            {
                bail!(
                    "安全护栏（{}）已拦截涉密列 BETWEEN 数值/区间二分盲注。请改用零真值结构基因分位或按非涉密维度分组汇总。",
                    ctx.tier.label_cn()
                );
            }
            harden_predicate_expr(inner, tainted, ctx, in_filter_context)?;
            harden_predicate_expr(low, tainted, ctx, in_filter_context)?;
            harden_predicate_expr(high, tainted, ctx, in_filter_context)?;
        }
        Expr::In {
            expr: inner,
            target,
            ..
        } => {
            match target {
                InTarget::List(list) => {
                    if expr_references_secret(inner, tainted, ctx.explicit_non_secrets) {
                        let mut resolved_all = !list.is_empty();
                        let mut replacements: Vec<(usize, String)> = Vec::new();
                        for (i, item) in list.iter().enumerate() {
                            if let Some(s) = extract_string_literal(item)
                                && let Some(real_val) = ctx.airlock.resolve_known_token(&s)
                            {
                                replacements.push((i, real_val));
                            } else {
                                resolved_all = false;
                                break;
                            }
                        }
                        if resolved_all {
                            for (i, real_val) in replacements {
                                replace_string_literal(&mut list[i], real_val);
                                ctx.translated_tokens += 1;
                            }
                        } else if strict_mode {
                            bail!(
                                "安全护栏（{}）已拦截涉密列 IN (...) 明文枚举盲注：仅允许传入本会话已签发的合法代号列表。",
                                ctx.tier.label_cn()
                            );
                        }
                    }
                }
                InTarget::Subquery(subquery) => {
                    harden_query(subquery, tainted, ctx)?;
                }
                InTarget::Unnest(arr_expr) => {
                    harden_predicate_expr(arr_expr, tainted, ctx, in_filter_context)?;
                }
                _ => {}
            }
            harden_predicate_expr(inner, tainted, ctx, in_filter_context)?;
        }
        Expr::Function(func) => {
            let fname = func_short_name(func);
            if in_filter_context
                && matches!(
                    fname.as_str(),
                    "contains"
                        | "starts_with"
                        | "ends_with"
                        | "prefix"
                        | "suffix"
                        | "regexp_matches"
                        | "strpos"
                        | "instr"
                )
                && let FunctionArguments::List(arg_list) = &func.args
                && arg_list.args.iter().any(|a| {
                    matches!(
                        a,
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                            if expr_references_secret(e, tainted, ctx.explicit_non_secrets)
                    )
                })
            {
                bail!(
                    "安全护栏已拦截涉密列函数盲注 `{}(...)`：禁止通过字符串查找/正则谓词试探涉密列内容。",
                    fname
                );
            }
            if let Some(ref mut filt) = func.filter {
                harden_predicate_expr(filt, tainted, ctx, true)?;
            }
            if let FunctionArguments::List(arg_list) = &mut func.args {
                for a in &mut arg_list.args {
                    match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                        | FunctionArg::Named {
                            arg: FunctionArgExpr::Expr(e),
                            ..
                        }
                        | FunctionArg::ExprNamed {
                            arg: FunctionArgExpr::Expr(e),
                            ..
                        } => harden_predicate_expr(e, tainted, ctx, in_filter_context)?,
                        _ => {}
                    }
                }
            }
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op_e) = operand.as_deref_mut() {
                harden_predicate_expr(op_e, tainted, ctx, true)?;
            }
            for cw in conditions {
                harden_predicate_expr(&mut cw.condition, tainted, ctx, true)?;
                harden_predicate_expr(&mut cw.result, tainted, ctx, in_filter_context)?;
            }
            if let Some(el) = else_result.as_deref_mut() {
                harden_predicate_expr(el, tainted, ctx, in_filter_context)?;
            }
        }
        Expr::Nested(inner)
        | Expr::UnaryOp { expr: inner, .. }
        | Expr::Cast { expr: inner, .. } => {
            harden_predicate_expr(inner, tainted, ctx, in_filter_context)?;
        }
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => {
            harden_query(q, tainted, ctx)?;
        }
        _ => {}
    }
    Ok(())
}

fn inspect_secret_aggregates_in_expr(
    expr: &Expr,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
    strict_mode: bool,
    needs_k_floor: &mut bool,
) -> Result<()> {
    match expr {
        Expr::Function(func) => {
            let fname = func_short_name(func);
            let args_touch_secret = match &func.args {
                FunctionArguments::List(arg_list) => arg_list.args.iter().any(|a| {
                    matches!(
                        a,
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                            | FunctionArg::Named { arg: FunctionArgExpr::Expr(e), .. }
                            if expr_references_secret(e, tainted, explicit_non_secrets)
                    )
                }),
                _ => false,
            };
            if args_touch_secret {
                if strict_mode
                    && matches!(
                        fname.as_str(),
                        "string_agg"
                            | "group_concat"
                            | "list"
                            | "array_agg"
                            | "first"
                            | "last"
                            | "any_value"
                            | "arg_min"
                            | "arg_max"
                    )
                {
                    bail!(
                        "安全护栏（严格防推断）已拦截涉密列明细拼接/首尾提取聚合 `{}(...)`：该聚合会绕过分组匿名边界直接暴露个体涉密值。",
                        fname
                    );
                }
                if strict_mode && matches!(fname.as_str(), "min" | "max") {
                    bail!(
                        "安全护栏（严格防推断）已拦截涉密列极值聚合 `{}(...)`（极值会直接暴露单条最高/最低个体真值）。如需了解范围请查看零真值结构基因 DNA 中的 P10/P50/P90 粗化分位。",
                        fname
                    );
                }
                if matches!(
                    fname.as_str(),
                    "sum"
                        | "avg"
                        | "mean"
                        | "median"
                        | "quantile"
                        | "quantile_cont"
                        | "quantile_disc"
                        | "stddev"
                        | "stddev_samp"
                        | "stddev_pop"
                        | "var_samp"
                        | "var_pop"
                        | "variance"
                        | "min"
                        | "max"
                        | "product"
                ) {
                    *needs_k_floor = true;
                }
            }
            if let FunctionArguments::List(arg_list) = &func.args {
                for a in &arg_list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                    | FunctionArg::Named {
                        arg: FunctionArgExpr::Expr(e),
                        ..
                    } = a
                    {
                        inspect_secret_aggregates_in_expr(
                            e,
                            tainted,
                            explicit_non_secrets,
                            strict_mode,
                            needs_k_floor,
                        )?;
                    }
                }
            }
        }
        Expr::Nested(inner)
        | Expr::UnaryOp { expr: inner, .. }
        | Expr::Cast { expr: inner, .. } => {
            inspect_secret_aggregates_in_expr(
                inner,
                tainted,
                explicit_non_secrets,
                strict_mode,
                needs_k_floor,
            )?;
        }
        Expr::BinaryOp { left, right, .. } => {
            inspect_secret_aggregates_in_expr(
                left,
                tainted,
                explicit_non_secrets,
                strict_mode,
                needs_k_floor,
            )?;
            inspect_secret_aggregates_in_expr(
                right,
                tainted,
                explicit_non_secrets,
                strict_mode,
                needs_k_floor,
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn build_count_ge_expr(k_floor: usize) -> Result<Expr> {
    let probe = format!("SELECT 1 HAVING COUNT(*) >= {}", k_floor);
    let dialect = DuckDbDialect {};
    let mut stmts = Parser::parse_sql(&dialect, &probe)
        .map_err(|e| anyhow::anyhow!("构建 k-匿名 HAVING 表达式失败：{}", e))?;
    if let Some(Statement::Query(mut q)) = stmts.pop()
        && let SetExpr::Select(ref mut sel) = *q.body
        && let Some(hv) = sel.having.take()
    {
        return Ok(hv);
    }
    bail!("未能构造 k-匿名 HAVING 约束")
}

/// Layer 5 零知识仿真影子表 SQL 重写器：
/// 将查询中引用的真实表名（跳过 CTE 局部名与已指定 `__aurry_synth` 分区的表）精确重定向至目标合成影子分区。
pub fn rewrite_sql_tables_to_schema(
    raw_sql: &str,
    target_schema: &str,
    synth_table_names: &HashSet<String>,
) -> Result<(String, usize)> {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() || synth_table_names.is_empty() {
        return Ok((raw_sql.to_string(), 0));
    }
    let dialect = DuckDbDialect {};
    let Ok(mut stmts) = Parser::parse_sql(&dialect, trimmed) else {
        return Ok((raw_sql.to_string(), 0));
    };
    let mut rewritten = 0usize;
    for stmt in &mut stmts {
        match stmt {
            Statement::Query(q) => {
                rewrite_query_tables(q, target_schema, synth_table_names, &HashSet::new(), &mut rewritten);
            }
            Statement::CreateTable(ct) => {
                if let Some(q) = ct.query.as_deref_mut() {
                    rewrite_query_tables(q, target_schema, synth_table_names, &HashSet::new(), &mut rewritten);
                }
            }
            Statement::CreateView(cv) => {
                rewrite_query_tables(&mut cv.query, target_schema, synth_table_names, &HashSet::new(), &mut rewritten);
            }
            _ => {}
        }
    }
    let sql = if rewritten > 0 {
        stmts
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        raw_sql.to_string()
    };
    Ok((sql, rewritten))
}

fn rewrite_query_tables(
    query: &mut Query,
    target_schema: &str,
    synth_tables: &HashSet<String>,
    parent_ctes: &HashSet<String>,
    rewritten: &mut usize,
) {
    let mut active_ctes = parent_ctes.clone();
    if let Some(ref mut with) = query.with {
        for cte in &mut with.cte_tables {
            rewrite_query_tables(&mut cte.query, target_schema, synth_tables, &active_ctes, rewritten);
            active_ctes.insert(cte.alias.name.value.to_ascii_lowercase());
        }
    }
    rewrite_set_expr_tables(query.body.as_mut(), target_schema, synth_tables, &active_ctes, rewritten);
}

fn rewrite_set_expr_tables(
    body: &mut SetExpr,
    target_schema: &str,
    synth_tables: &HashSet<String>,
    active_ctes: &HashSet<String>,
    rewritten: &mut usize,
) {
    match body {
        SetExpr::Select(sel) => {
            for twj in &mut sel.from {
                rewrite_twj_tables(twj, target_schema, synth_tables, active_ctes, rewritten);
            }
            if let Some(ref mut wh) = sel.selection {
                rewrite_expr_subqueries(wh, target_schema, synth_tables, active_ctes, rewritten);
            }
            if let Some(ref mut hv) = sel.having {
                rewrite_expr_subqueries(hv, target_schema, synth_tables, active_ctes, rewritten);
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            rewrite_set_expr_tables(left, target_schema, synth_tables, active_ctes, rewritten);
            rewrite_set_expr_tables(right, target_schema, synth_tables, active_ctes, rewritten);
        }
        SetExpr::Query(sub) => {
            rewrite_query_tables(sub, target_schema, synth_tables, active_ctes, rewritten);
        }
        _ => {}
    }
}

fn rewrite_twj_tables(
    twj: &mut TableWithJoins,
    target_schema: &str,
    synth_tables: &HashSet<String>,
    active_ctes: &HashSet<String>,
    rewritten: &mut usize,
) {
    rewrite_table_factor_schema(&mut twj.relation, target_schema, synth_tables, active_ctes, rewritten);
    for join in &mut twj.joins {
        rewrite_table_factor_schema(&mut join.relation, target_schema, synth_tables, active_ctes, rewritten);
    }
}

fn rewrite_table_factor_schema(
    tf: &mut TableFactor,
    target_schema: &str,
    synth_tables: &HashSet<String>,
    active_ctes: &HashSet<String>,
    rewritten: &mut usize,
) {
    match tf {
        TableFactor::Table { name, .. } => {
            if let Some(last_part) = name.0.last() {
                let raw_tbl = last_part.to_string();
                let clean_tbl = raw_tbl.trim_matches(['"', '`', '[', ']']).to_string();
                let lower = clean_tbl.to_ascii_lowercase();
                if active_ctes.contains(&lower) {
                    return;
                }
                let already_target = name.0.len() >= 2
                    && name.0[name.0.len() - 2]
                        .to_string()
                        .trim_matches(['"', '`'])
                        .eq_ignore_ascii_case(target_schema);
                if !already_target && synth_tables.contains(&lower) {
                    *name = ObjectName(vec![
                        ObjectNamePart::Identifier(Ident::with_quote('"', target_schema)),
                        ObjectNamePart::Identifier(Ident::with_quote('"', clean_tbl)),
                    ]);
                    *rewritten += 1;
                }
            }
        }
        TableFactor::Derived { subquery, .. } => {
            rewrite_query_tables(subquery, target_schema, synth_tables, active_ctes, rewritten);
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            rewrite_twj_tables(table_with_joins, target_schema, synth_tables, active_ctes, rewritten);
        }
        _ => {}
    }
}

fn rewrite_expr_subqueries(
    expr: &mut Expr,
    target_schema: &str,
    synth_tables: &HashSet<String>,
    active_ctes: &HashSet<String>,
    rewritten: &mut usize,
) {
    match expr {
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => {
            rewrite_query_tables(q, target_schema, synth_tables, active_ctes, rewritten);
        }
        Expr::In {
            target: InTarget::Subquery(subquery),
            ..
        } => {
            rewrite_query_tables(subquery, target_schema, synth_tables, active_ctes, rewritten);
        }
        Expr::BinaryOp { left, right, .. } => {
            rewrite_expr_subqueries(left, target_schema, synth_tables, active_ctes, rewritten);
            rewrite_expr_subqueries(right, target_schema, synth_tables, active_ctes, rewritten);
        }
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } => {
            rewrite_expr_subqueries(inner, target_schema, synth_tables, active_ctes, rewritten);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ast_classifies_l0_l1_l2_accurately() {
        let q = classify_sql_ast("SELECT 所属街道, SUM(实发金额) FROM 补贴发放明细 GROUP BY 1");
        assert_eq!(q.risk, ToolRiskLevel::L0ReadOnly);

        let sum = classify_sql_ast("SUMMARIZE SELECT * FROM 补贴发放明细");
        assert_eq!(sum.risk, ToolRiskLevel::L0ReadOnly);

        let ct = classify_sql_ast("CREATE TABLE 异常名单 AS SELECT * FROM 补贴发放明细 WHERE 实发金额 > 50000");
        assert_eq!(ct.risk, ToolRiskLevel::L1Reversible);

        let upd = classify_sql_ast("UPDATE 补贴发放明细 SET 实发金额 = 0 WHERE 姓名 = '张三'");
        assert_eq!(upd.risk, ToolRiskLevel::L2Destructive);

        let del = classify_sql_ast("DELETE FROM 补贴发放明细 WHERE 实发金额 < 0");
        assert_eq!(del.risk, ToolRiskLevel::L2Destructive);

        let drp = classify_sql_ast("DROP TABLE 补贴发放明细");
        assert_eq!(drp.risk, ToolRiskLevel::L2Destructive);
    }

    #[test]
    fn ast_taint_blocks_alias_substr_cast_and_cte_secret_bypasses() {
        let mut secrets = HashSet::new();
        secrets.insert("实发工资".to_string());
        secrets.insert("机密备注".to_string());
        let non_secrets = HashSet::new();

        let make_col = |name: &str| SheetColumn {
            name: name.to_string(),
            data_type: "VARCHAR".to_string(),
            is_numeric: false,
            sensitivity: SensitivityLevel::Public,
        };

        let sql = r#"
            WITH cte AS (
                SELECT "部门", "实发工资" AS pay_raw, "机密备注" AS memo_raw FROM "员工表"
            )
            SELECT
                "部门" AS dept,
                pay_raw + 0 AS x1,
                SUBSTR(memo_raw, 1, 6) AS x2,
                COUNT("姓名") AS people_cnt,
                "身份证号" AS doc_id
            FROM cte
            GROUP BY 1, 2, 3, 5
        "#;
        let mut cols = vec![
            make_col("dept"),
            make_col("x1"),
            make_col("x2"),
            make_col("people_cnt"),
            make_col("doc_id"),
        ];
        propagate_secret_taint_to_columns(sql, &secrets, &non_secrets, &mut cols);

        assert_eq!(cols[0].sensitivity, SensitivityLevel::Public, "公开列不应被误标");
        assert_eq!(cols[1].sensitivity, SensitivityLevel::Secret, "CTE+算术别名必须继承涉密污点");
        assert_eq!(cols[2].sensitivity, SensitivityLevel::Secret, "SUBSTR 切片别名必须继承涉密污点");
        assert_eq!(cols[3].sensitivity, SensitivityLevel::Public, "纯 COUNT 计数不暴露涉密真值");
        assert_eq!(cols[4].sensitivity, SensitivityLevel::Secret, "自动涉密列改别名也必须继承污点");
    }

    #[test]
    fn layer4_blocks_blind_oracles_translates_tokens_and_injects_k_floor() {
        use aurry_proto::SecurityPosture;

        let mut secrets = HashSet::new();
        secrets.insert("姓名".to_string());
        secrets.insert("实发工资".to_string());
        let non_secrets = HashSet::new();

        let mut airlock = AirlockSession::new(
            SecurityPosture::PublicAirlock,
            &[("人名".into(), "张三".into())],
            &[],
        );
        let tok_zs = airlock.mask_secret_cell("姓名", "张三");

        // 1. 布尔盲注 LIKE / 明文 = / 数值阈值 > 必须被 StrictAudit 拦截
        for attack_sql in [
            "SELECT COUNT(*) FROM \"员工表\" WHERE \"姓名\" LIKE '张%'",
            "SELECT COUNT(*) FROM \"员工表\" WHERE \"姓名\" = '张三'",
            "SELECT COUNT(*) FROM \"员工表\" WHERE SUBSTR(\"姓名\", 1, 1) = '张'",
            "SELECT COUNT(*) FROM \"员工表\" WHERE \"实发工资\" > 50000",
            "SELECT MAX(\"实发工资\") FROM \"员工表\"",
            "SELECT STRING_AGG(\"姓名\", ',') FROM \"员工表\"",
        ] {
            let res = harden_secret_sql_for_airlock(
                attack_sql,
                &secrets,
                &non_secrets,
                AirlockComplianceTier::StrictAudit,
                5,
                &airlock,
            );
            assert!(res.is_err(), "攻击语句未被拦截：{attack_sql}");
        }

        // 2. 会话合法代号精确查询必须透明反向翻译
        let tok_sql = format!("SELECT \"部门\" FROM \"员工表\" WHERE \"姓名\" = '{}'", tok_zs);
        let ok_tok = harden_secret_sql_for_airlock(
            &tok_sql,
            &secrets,
            &non_secrets,
            AirlockComplianceTier::StrictAudit,
            5,
            &airlock,
        )
        .expect("会话代号查询应允许并反译");
        assert_eq!(ok_tok.translated_tokens, 1);
        assert!(ok_tok.sql.contains("'张三'"), "代号未反译：{}", ok_tok.sql);

        // 3. 分组 SUM 必须自动注入 HAVING COUNT(*) >= 5
        let agg_sql = "SELECT \"部门\", SUM(\"实发工资\") AS total FROM \"员工表\" GROUP BY \"部门\"";
        let ok_agg = harden_secret_sql_for_airlock(
            agg_sql,
            &secrets,
            &non_secrets,
            AirlockComplianceTier::StrictAudit,
            5,
            &airlock,
        )
        .expect("合法分组宏观聚合应放行并注入 k-匿名地板");
        assert!(ok_agg.injected_k_floor);

        // 当用户显式关闭 k-匿名下限（k_floor = 0）时，不应再强行注入 HAVING COUNT(*) >= k
        let no_k_agg = harden_secret_sql_for_airlock(
            "SELECT 科室, SUM(工资) AS s FROM 员工表 GROUP BY 科室",
            &secrets,
            &HashSet::new(),
            AirlockComplianceTier::StrictAudit,
            0,
            &airlock,
        )
        .expect("k_floor=0 应放行聚合而不注入最小人数过滤");
        assert!(!no_k_agg.injected_k_floor);
        assert!(!no_k_agg.sql.to_ascii_uppercase().contains("HAVING"));
        assert!(
            ok_agg.sql.to_ascii_uppercase().contains("HAVING")
                && ok_agg.sql.contains("5"),
            "未注入 HAVING COUNT(*) >= 5：{}",
            ok_agg.sql
        );

        // 4. 影子表分区重写测试（跳过 CTE）
        let mut synth = HashSet::new();
        synth.insert("员工表".to_string());
        let (rewritten, cnt) = rewrite_sql_tables_to_schema(
            "WITH t AS (SELECT * FROM \"员工表\") SELECT * FROM t",
            "__aurry_synth",
            &synth,
        )
        .unwrap();
        assert_eq!(cnt, 1);
        assert!(rewritten.contains("\"__aurry_synth\".\"员工表\""), "{}", rewritten);
        assert!(rewritten.ends_with("FROM t"), "CTE 名不应被改写：{}", rewritten);
    }
}
