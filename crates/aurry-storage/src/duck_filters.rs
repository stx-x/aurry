//! 列头漏斗微语法编译器与全表跨列智能剪枝 WHERE 谓词生成器。

use anyhow::{Result, bail};
use aurry_proto::ActiveColumnFilter;

use crate::duck_format::{
    escape_sql_str, is_numeric_duck_type, is_temporal_duck_type, is_text_duck_type,
    parse_numeric_literal, quote_ident,
};

/// 构造全局放大镜跨列智能剪枝 WHERE 谓词：
/// - 自动跳过 BLOB/BYTEA/BIT 二进制列，避免强转异常；
/// - 纯文本关键词跳过 INT/DOUBLE/DATE/BOOLEAN 列，200 列宽表提速 4~5×；
/// - 完整转义 LIKE 通配符 `%` / `_` / `\` 与单引号，保证字面精确包含匹配。
pub(crate) fn build_global_filter_predicate(cols: &[(String, String)], query: &str) -> String {
    let trimmed = query.trim();
    if trimmed.is_empty() || cols.is_empty() {
        return "1 = 1".to_string();
    }
    let needle_lower = trimmed.to_lowercase();
    let has_digit_or_num = trimmed
        .chars()
        .any(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | ':' | '/' | '+'));
    let is_bool_like = "true".contains(&needle_lower) || "false".contains(&needle_lower);

    let escaped_like = trimmed
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
        .replace('\'', "''");
    let like_pat = format!("'%{}%'", escaped_like);

    let mut terms = Vec::new();
    for (name, data_type) in cols {
        let up = data_type.to_ascii_uppercase();
        if up.contains("BLOB") || up.contains("BYTEA") || up.contains("BIT") {
            continue;
        }
        let is_text = is_text_duck_type(data_type);
        let is_num = is_numeric_duck_type(data_type);
        let is_bool = up.contains("BOOL");
        let is_temporal = up.contains("DATE") || up.contains("TIME") || up.contains("INTERVAL");
        if !is_text {
            if is_bool && !is_bool_like {
                continue;
            }
            if (is_num || is_temporal) && !has_digit_or_num {
                continue;
            }
        }
        let qcol = quote_ident(name);
        if is_text {
            terms.push(format!("{qcol} ILIKE {like_pat} ESCAPE '\\'"));
        } else {
            terms.push(format!(
                "CAST({qcol} AS VARCHAR) ILIKE {like_pat} ESCAPE '\\'"
            ));
        }
    }

    if terms.is_empty() {
        "1 = 0".to_string()
    } else {
        format!("({})", terms.join(" OR "))
    }
}

/// 智能表头漏斗筛选微语法编译器（按数值 / 时间 / 文本列自动适配）
pub fn compile_column_filter_predicate(
    col_name: &str,
    dtype: &str,
    raw_expr: &str,
) -> Result<(String, ActiveColumnFilter)> {
    let expr = raw_expr.trim();
    if expr.is_empty() {
        bail!("筛选条件不能为空");
    }
    let q_col = quote_ident(col_name);
    let lower = expr.to_ascii_lowercase();
    let is_num = is_numeric_duck_type(dtype);
    let is_temp = is_temporal_duck_type(dtype);

    // 1. 空值 / 非空快捷语法
    if matches!(lower.as_str(), "null" | "=null" | "为空" | "空") {
        return Ok((
            format!("{} IS NULL", q_col),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} IS NULL", col_name),
            },
        ));
    }
    if matches!(lower.as_str(), "!null" | "!=null" | "非空" | "不为空") {
        return Ok((
            format!("{} IS NOT NULL", q_col),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} NOT NULL", col_name),
            },
        ));
    }

    // 2. 区间语法 `a..b`（带显式比较/匹配前缀如 `=a..b`、`!=a..b` 时保留为精确字面值，避免误判为区间）
    if !expr.starts_with(['=', '!', '>', '<', '^', '$', '~'])
        && let Some((lhs, rhs)) = expr.split_once("..")
    {
        let a = lhs.trim();
        let b = rhs.trim();
        if !a.is_empty() && !b.is_empty() {
            if is_num
                && let (Some(va), Some(vb)) = (parse_numeric_literal(a), parse_numeric_literal(b))
            {
                let (lo, hi) = if va <= vb { (va, vb) } else { (vb, va) };
                return Ok((
                    format!("TRY_CAST({} AS DOUBLE) BETWEEN {} AND {}", q_col, lo, hi),
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}..{}", col_name, a, b),
                    },
                ));
            }
            return Ok((
                format!(
                    "CAST({} AS VARCHAR) BETWEEN '{}' AND '{}'",
                    q_col,
                    escape_sql_str(a),
                    escape_sql_str(b)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} {}..{}", col_name, a, b),
                },
            ));
        }
    }

    // 3. 比较运算符（>=, <=, !=, <>, >, <, =）
    let ops = [">=", "<=", "!=", "<>", ">", "<", "="];
    for op in ops {
        if let Some(rest) = expr.strip_prefix(op) {
            let rhs = rest.trim();
            if rhs.is_empty() {
                bail!("筛选条件「{}」缺少比较值", expr);
            }
            let norm_op = if op == "<>" { "!=" } else { op };
            if is_num {
                let Some(val) = parse_numeric_literal(rhs) else {
                    bail!("数值列「{}」无法解析数字：{}", col_name, rhs);
                };
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR TRY_CAST({} AS DOUBLE) != {})", q_col, q_col, val)
                } else {
                    format!("TRY_CAST({} AS DOUBLE) {} {}", q_col, norm_op, val)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            } else if is_temp {
                let esc = escape_sql_str(rhs);
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR CAST({} AS VARCHAR) != '{}')", q_col, q_col, esc)
                } else {
                    format!("CAST({} AS VARCHAR) {} '{}'", q_col, norm_op, esc)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            } else {
                let esc = escape_sql_str(rhs);
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR CAST({} AS VARCHAR) != '{}')", q_col, q_col, esc)
                } else {
                    format!("CAST({} AS VARCHAR) {} '{}'", q_col, norm_op, esc)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            }
        }
    }

    // 4. 前缀 ^ / 后缀 $ / 排除 ! / 显式模糊 ~
    if let Some(rest) = expr.strip_prefix('^') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!("CAST({} AS VARCHAR) ILIKE '{}%'", q_col, escape_sql_str(kw)),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ^{}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('$') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!("CAST({} AS VARCHAR) ILIKE '%{}'", q_col, escape_sql_str(kw)),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ${}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('!') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!(
                    "({} IS NULL OR CAST({} AS VARCHAR) NOT ILIKE '%{}%')",
                    q_col,
                    q_col,
                    escape_sql_str(kw)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} !{}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('~') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!(
                    "CAST({} AS VARCHAR) ILIKE '%{}%'",
                    q_col,
                    escape_sql_str(kw)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ~{}", col_name, kw),
                },
            ));
        }
    }

    // 5. 默认裸输入：数值列若为合法数字则精确匹配（同时可输入 ~123 做模糊）；文本/时间列为包含查询
    if is_num {
        if let Some(val) = parse_numeric_literal(expr) {
            return Ok((
                format!("TRY_CAST({} AS DOUBLE) = {}", q_col, val),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} = {}", col_name, expr),
                },
            ));
        }
        return Ok((
            format!(
                "CAST({} AS VARCHAR) ILIKE '%{}%'",
                q_col,
                escape_sql_str(expr)
            ),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} ~{}", col_name, expr),
            },
        ));
    }

    Ok((
        format!(
            "CAST({} AS VARCHAR) ILIKE '%{}%'",
            q_col,
            escape_sql_str(expr)
        ),
        ActiveColumnFilter {
            column: col_name.to_string(),
            raw_expr: expr.to_string(),
            display_chip: format!("{} ~{}", col_name, expr),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_eq_filter_with_double_dots_is_not_misparsed_as_range() {
        let (pred, chip) = compile_column_filter_predicate("note", "VARCHAR", "=v1..v2").unwrap();
        assert_eq!(pred, "CAST(\"note\" AS VARCHAR) = 'v1..v2'");
        assert_eq!(chip.display_chip, "note =v1..v2");

        let (range_pred, _) = compile_column_filter_predicate("score", "DOUBLE", "10..50").unwrap();
        assert_eq!(range_pred, "TRY_CAST(\"score\" AS DOUBLE) BETWEEN 10 AND 50");
    }
}

