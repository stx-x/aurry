use aurry_proto::ToolRiskLevel;
use sqlparser::ast::Statement;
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
}
