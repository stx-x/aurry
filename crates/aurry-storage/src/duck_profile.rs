//! 列全景统计指标与分布直方图/时间粒度/分类高频画像。

use std::time::Instant;

use anyhow::{Result, bail};
use aurry_proto::{
    ColumnProfile, ColumnProfileKind, DistributionBucket, NumericProfileMetrics, SensitivityLevel,
    SheetColumn, TemporalGranularity, TemporalProfileMetrics, TextLengthMetrics,
};

use crate::cn_format::soften_secret_preview;
use crate::duck_format::{
    is_select_like_sql, quote_ident, split_sql_statements, strip_leading_sql_comments,
};
use crate::duck_store::DuckStore;

impl DuckStore {
    /// 双击表头计算的列全景统计指标与自适应分布直方图/时间粒度图/高频图数据
    pub fn profile_column(
        &self,
        active_sql: &str,
        col: &SheetColumn,
        temporal_granularity: TemporalGranularity,
    ) -> Result<ColumnProfile> {
        let started = Instant::now();
        let statements = split_sql_statements(active_sql.trim().trim_end_matches(';'));
        let last_raw = statements
            .last()
            .map(|s| s.as_str())
            .unwrap_or(active_sql)
            .trim()
            .trim_end_matches(';');
        let clean_sql = strip_leading_sql_comments(last_raw);
        if !is_select_like_sql(clean_sql) {
            bail!("当前查询不支持列统计画像");
        }

        let qc = quote_ident(&col.name);
        let (total_rows, non_null_count, distinct_count): (u64, u64, u64) = self.conn.query_row(
            &format!(
                "SELECT COUNT(*), COUNT({qc}), COUNT(DISTINCT {qc}) FROM ({clean_sql}) AS __base"
            ),
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(1).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(2).unwrap_or(0).max(0) as u64,
                ))
            },
        )?;
        let null_count = total_rows.saturating_sub(non_null_count);

        let mut numeric = None;
        let mut temporal = None;
        let mut text_len = None;
        let mut buckets = Vec::new();

        let kind = if col.is_numeric {
            if non_null_count > 0 {
                let stats_sql = format!(
                    "SELECT
                        COALESCE(MIN(v), 0.0),
                        COALESCE(QUANTILE_CONT(v, 0.25), 0.0),
                        COALESCE(MEDIAN(v), 0.0),
                        COALESCE(AVG(v), 0.0),
                        COALESCE(QUANTILE_CONT(v, 0.75), 0.0),
                        COALESCE(MAX(v), 0.0),
                        COALESCE(STDDEV_SAMP(v), 0.0),
                        COALESCE(SUM(v), 0.0)
                     FROM (
                        SELECT TRY_CAST({qc} AS DOUBLE) AS v
                        FROM ({clean_sql}) AS __n
                        WHERE TRY_CAST({qc} AS DOUBLE) IS NOT NULL
                     )"
                );
                let (min_v, p25, median, mean, p75, max_v, std_dev, sum_v): (
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                ) = self.conn.query_row(&stats_sql, [], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?;

                numeric = Some(NumericProfileMetrics {
                    min: min_v,
                    p25,
                    median,
                    mean,
                    p75,
                    max: max_v,
                    std_dev,
                    sum: sum_v,
                });

                if (max_v - min_v).abs() < 1e-12 {
                    let raw_num = if (min_v - min_v.round()).abs() < 1e-9 {
                        format!("{}", min_v.round() as i64)
                    } else {
                        format!("{:.6}", min_v)
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_string()
                    };
                    buckets.push(DistributionBucket {
                        label: format_compact_metric(min_v),
                        detail: format!("= {}", format_compact_metric(min_v)),
                        count: non_null_count,
                        share: 1.0,
                        filter_expr: Some(format!("={}", raw_num)),
                    });
                } else {
                    let bin_total = 12usize;
                    let step = (max_v - min_v) / (bin_total as f64);
                    let hist_sql = format!(
                        "SELECT
                            LEAST(GREATEST(CAST(FLOOR((v - ({min_v})) / ({step})) AS BIGINT), 0), 11) AS b,
                            COUNT(*) AS cnt
                         FROM (
                            SELECT TRY_CAST({qc} AS DOUBLE) AS v
                            FROM ({clean_sql}) AS __h
                            WHERE TRY_CAST({qc} AS DOUBLE) IS NOT NULL
                         )
                         GROUP BY b
                         ORDER BY b ASC"
                    );
                    let mut counts = [0u64; 12];
                    let mut stmt = self.conn.prepare(&hist_sql)?;
                    let rows = stmt.query_map([], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                    })?;
                    for pair in rows {
                        let (b, c) = pair?;
                        if (0..12).contains(&b) {
                            counts[b as usize] = c.max(0) as u64;
                        }
                    }
                    for (i, &cnt) in counts.iter().enumerate() {
                        let lo = min_v + (i as f64) * step;
                        let hi = if i + 1 == bin_total {
                            max_v
                        } else {
                            min_v + ((i + 1) as f64) * step
                        };
                        buckets.push(DistributionBucket {
                            label: format_compact_metric(lo),
                            detail: format!(
                                "{} .. {}",
                                format_compact_metric(lo),
                                format_compact_metric(hi)
                            ),
                            count: cnt,
                            share: (cnt as f64) / (non_null_count.max(1) as f64),
                            filter_expr: Some(format!("{:.2}..{:.2}", lo, hi)),
                        });
                    }
                }
            }
            ColumnProfileKind::Numeric
        } else if col.is_temporal() {
            if non_null_count > 0 {
                let is_pure_date = col.data_type.eq_ignore_ascii_case("DATE");
                let (min_val, max_val, span_secs): (String, String, f64) = self
                    .conn
                    .query_row(
                        &format!(
                            "SELECT
                                COALESCE(CAST(MIN({qc}) AS VARCHAR), '—'),
                                COALESCE(CAST(MAX({qc}) AS VARCHAR), '—'),
                                COALESCE(
                                    EPOCH(MAX(TRY_CAST({qc} AS TIMESTAMP)))
                                    - EPOCH(MIN(TRY_CAST({qc} AS TIMESTAMP))),
                                    0.0
                                )
                             FROM ({clean_sql}) AS __t WHERE {qc} IS NOT NULL"
                        ),
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, f64>(2).unwrap_or(0.0))),
                    )
                    .unwrap_or_else(|_| ("—".into(), "—".into(), 0.0));

                let span_secs = span_secs.max(0.0);
                let span_days = span_secs / 86_400.0;
                let active_granularity = match temporal_granularity {
                    TemporalGranularity::Auto => {
                        if span_days > 1095.0 {
                            TemporalGranularity::Year
                        } else if span_days > 540.0 {
                            TemporalGranularity::Quarter
                        } else if span_days > 120.0 {
                            TemporalGranularity::Month
                        } else if span_days > 35.0 {
                            TemporalGranularity::Week
                        } else if span_days > 2.5 || is_pure_date {
                            TemporalGranularity::Day
                        } else {
                            TemporalGranularity::Hour
                        }
                    }
                    other => other,
                };

                let (trunc_unit, lbl_sql, detail_sql, end_expr_sql) = match active_granularity {
                    TemporalGranularity::Year => (
                        "year",
                        "STRFTIME(b, '%Y年')".to_string(),
                        "STRFTIME(b, '%Y年')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-01-01') || '..' || STRFTIME(b, '%Y-12-31')"
                        } else {
                            "STRFTIME(b, '%Y-01-01') || '..' || STRFTIME(b, '%Y-12-31 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Quarter => (
                        "quarter",
                        "SUBSTR(STRFTIME(b, '%Y'), 3, 2) || ' Q' || CAST(EXTRACT(QUARTER FROM b) AS VARCHAR)".to_string(),
                        "STRFTIME(b, '%Y年') || ' 第' || CAST(EXTRACT(QUARTER FROM b) AS VARCHAR) || '季度'".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 3 MONTH - INTERVAL 1 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 3 MONTH - INTERVAL 1 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Month => (
                        "month",
                        "STRFTIME(b, '%y-%m')".to_string(),
                        "STRFTIME(b, '%Y年%m月')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 1 MONTH - INTERVAL 1 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 1 MONTH - INTERVAL 1 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Week => (
                        "week",
                        "STRFTIME(b, '%m-%d')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d') || ' ~ ' || STRFTIME(b + INTERVAL 6 DAY, '%m-%d')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 6 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 6 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Day | TemporalGranularity::Auto => (
                        "day",
                        "STRFTIME(b, '%m-%d')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d')".to_string(),
                        if is_pure_date {
                            "'=' || STRFTIME(b, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Hour => (
                        "hour",
                        "STRFTIME(b, '%H时')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d %H:00')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d %H:00:00') || '..' || STRFTIME(b, '%Y-%m-%d %H:59:59')",
                    ),
                };

                let period_count: u64 = self
                    .conn
                    .query_row(
                        &format!(
                            "SELECT COUNT(DISTINCT DATE_TRUNC('{trunc_unit}', TRY_CAST({qc} AS TIMESTAMP)))
                             FROM ({clean_sql}) AS __tp
                             WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL"
                        ),
                        [],
                        |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
                    )
                    .unwrap_or(0);

                let ts_sql = format!(
                    "WITH grouped AS (
                        SELECT DATE_TRUNC('{trunc_unit}', TRY_CAST({qc} AS TIMESTAMP)) AS b,
                               COUNT(*) AS cnt
                        FROM ({clean_sql}) AS __tb
                        WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL
                        GROUP BY b
                        ORDER BY b ASC
                        LIMIT 48
                     )
                     SELECT {lbl_sql}, {detail_sql}, cnt, {end_expr_sql}
                     FROM grouped
                     ORDER BY b ASC"
                );
                let mut peak_label = String::new();
                let mut peak_count = 0u64;
                if let Ok(mut stmt) = self.conn.prepare(&ts_sql)
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                {
                    for item in rows.flatten() {
                        let (short_lbl, detail_lbl, cnt_i, flt_expr) = item;
                        let cnt = cnt_i.max(0) as u64;
                        if cnt > peak_count {
                            peak_count = cnt;
                            peak_label = detail_lbl.clone();
                        }
                        buckets.push(DistributionBucket {
                            label: short_lbl,
                            detail: detail_lbl,
                            count: cnt,
                            share: (cnt as f64) / (non_null_count.max(1) as f64),
                            filter_expr: Some(flt_expr),
                        });
                    }
                }

                // 周一(1) ~ 周日(7) 周内分布节律
                let mut weekday_counts = [0u64; 7];
                let dow_sql = format!(
                    "SELECT CAST(EXTRACT(ISODOW FROM TRY_CAST({qc} AS TIMESTAMP)) AS INTEGER) AS d,
                            COUNT(*) AS cnt
                     FROM ({clean_sql}) AS __dow
                     WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL
                     GROUP BY d"
                );
                if let Ok(mut stmt) = self.conn.prepare(&dow_sql)
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?))
                    })
                {
                    for item in rows.flatten() {
                        let (d, c) = item;
                        if (1..=7).contains(&d) {
                            weekday_counts[(d - 1) as usize] = c.max(0) as u64;
                        }
                    }
                }

                temporal = Some(TemporalProfileMetrics {
                    min_val,
                    max_val,
                    requested_granularity: temporal_granularity,
                    active_granularity,
                    span_human: format_temporal_span_cn(span_secs),
                    period_count,
                    peak_label,
                    peak_count,
                    weekday_counts,
                });
            }
            ColumnProfileKind::Temporal
        } else {
            if non_null_count > 0 {
                let (min_c, max_c, avg_c): (i64, i64, f64) = self.conn.query_row(
                    &format!(
                        "SELECT
                            COALESCE(MIN(LENGTH(s)), 0),
                            COALESCE(MAX(LENGTH(s)), 0),
                            COALESCE(AVG(LENGTH(s)), 0.0)
                         FROM (
                            SELECT CAST({qc} AS VARCHAR) AS s
                            FROM ({clean_sql}) AS __l
                            WHERE {qc} IS NOT NULL
                         )"
                    ),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                text_len = Some(TextLengthMetrics {
                    min_chars: min_c.max(0) as usize,
                    max_chars: max_c.max(0) as usize,
                    avg_chars: avg_c,
                });

                let top_sql = format!(
                    "SELECT CAST({qc} AS VARCHAR) AS val, COUNT(*) AS cnt
                     FROM ({clean_sql}) AS __cat
                     WHERE {qc} IS NOT NULL
                     GROUP BY val
                     ORDER BY cnt DESC, val ASC
                     LIMIT 10"
                );
                let mut stmt = self.conn.prepare(&top_sql)?;
                let rows = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?;
                for item in rows {
                    let (raw_val, cnt_i) = item?;
                    let cnt = cnt_i.max(0) as u64;
                    let filter_expr = if col.sensitivity == SensitivityLevel::Secret {
                        None
                    } else {
                        Some(format!("={}", raw_val))
                    };
                    let display_val = if col.sensitivity == SensitivityLevel::Secret {
                        soften_secret_preview(&raw_val)
                    } else {
                        raw_val
                    };
                    let short_lbl: String = display_val.chars().take(8).collect();
                    buckets.push(DistributionBucket {
                        label: short_lbl,
                        detail: display_val,
                        count: cnt,
                        share: (cnt as f64) / (total_rows.max(1) as f64),
                        filter_expr,
                    });
                }
            }
            ColumnProfileKind::Categorical
        };

        Ok(ColumnProfile {
            column_name: col.name.clone(),
            data_type: col.data_type.clone(),
            kind,
            sensitivity: col.sensitivity,
            total_rows,
            non_null_count,
            null_count,
            distinct_count,
            numeric,
            temporal,
            text_len,
            buckets,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }
}

fn format_temporal_span_cn(secs: f64) -> String {
    if secs < 60.0 {
        return "同一时刻".to_string();
    }
    let days = (secs / 86_400.0).floor() as u64;
    if days >= 365 {
        let years = days / 365;
        let months = (days % 365) / 30;
        if months > 0 {
            format!("{} 年 {} 个月", years, months)
        } else {
            format!("{} 年", years)
        }
    } else if days >= 60 {
        let months = days / 30;
        let rem_days = days % 30;
        if rem_days > 0 {
            format!("{} 个月 {} 天", months, rem_days)
        } else {
            format!("{} 个月", months)
        }
    } else if days >= 1 {
        format!("{} 天", days)
    } else {
        let hours = (secs / 3600.0).floor() as u64;
        if hours >= 1 {
            format!("{} 小时", hours)
        } else {
            format!("{} 分钟", (secs / 60.0).round() as u64)
        }
    }
}

fn format_compact_metric(v: f64) -> String {
    let abs = v.abs();
    if abs >= 100_000_000.0 {
        format!("{:.2}亿", v / 100_000_000.0)
    } else if abs >= 10_000.0 {
        format!("{:.1}w", v / 10_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v)
    } else {
        format!("{:.2}", v)
    }
}

