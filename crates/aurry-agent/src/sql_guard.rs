use std::collections::HashSet;

use aurry_proto::{SensitivityLevel, SheetColumn, ToolRiskLevel};
use aurry_storage::cn_format::classify_column_sensitivity;
use sqlparser::ast::{
    Expr, FunctionArg, FunctionArgExpr, FunctionArguments, Query, SelectItem, SetExpr, Statement,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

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

    taint_from_query(query, &mut tainted, explicit_non_secret_cols, columns);
}

fn taint_from_query(
    query: &Query,
    tainted: &mut HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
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
                        && select_item_is_secret(item, tainted, explicit_non_secrets)
                    {
                        tainted.insert(col_def.name.value.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    // 2. 将最外层 SELECT / UNION 各分支的表达式污点映射到输出列
    apply_set_expr_taint(query.body.as_ref(), tainted, explicit_non_secrets, columns);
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
                    if select_item_is_secret(item, tainted, explicit_non_secrets) {
                        col.sensitivity = SensitivityLevel::Secret;
                    }
                }
                return;
            }
            // 混合 `SELECT *, expr AS alias` 场景：按显式别名 + 首尾定位双向对齐
            for item in &sel.projection {
                if let SelectItem::ExprWithAlias { expr, alias } = item
                    && expr_references_secret(expr, tainted, explicit_non_secrets)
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
                    && select_item_is_secret(item, tainted, explicit_non_secrets)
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
                    && select_item_is_secret(item, tainted, explicit_non_secrets)
                {
                    columns[total_cols - 1 - rev_i].sensitivity = SensitivityLevel::Secret;
                }
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            apply_set_expr_taint(left, tainted, explicit_non_secrets, columns);
            apply_set_expr_taint(right, tainted, explicit_non_secrets, columns);
        }
        SetExpr::Query(sub) => {
            apply_set_expr_taint(sub.body.as_ref(), tainted, explicit_non_secrets, columns);
        }
        _ => {}
    }
}

fn select_item_is_secret(
    item: &SelectItem,
    tainted: &HashSet<String>,
    explicit_non_secrets: &HashSet<String>,
) -> bool {
    match item {
        SelectItem::UnnamedExpr(expr)
        | SelectItem::ExprWithAlias { expr, .. }
        | SelectItem::ExprWithAliases { expr, .. } => {
            expr_references_secret(expr, tainted, explicit_non_secrets)
        }
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => false,
    }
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
}
