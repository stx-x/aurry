use std::cmp::Ordering;
use std::sync::LazyLock;

use aurry_proto::SensitivityLevel;
use chrono::{Local, TimeZone, Timelike};
use icu_collator::{Collator, CollatorBorrowed, options::CollatorOptions};
use icu_locale_core::locale;
use pinyin::ToPinyin;
use regex::Regex;

static RE_SECRET_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(姓名|名字|客户名|联系人|法人|经办人|收款人|户名|身份证|证件号|信用代码|手机号?|电话|联系方式|银行卡|卡号|账号|住址|详细地址|密码|密级|name|id_card|phone|mobile|ssn|email)").unwrap()
});

static RE_SENSITIVE_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(金额|实发|应发|补贴|工资|薪资|薪酬|单价|总额|余额|差额|收入|支出|合同额|合同号|amount|salary|price|balance)").unwrap()
});

static RE_CN_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[1-9]\d{5}(?:18|19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]$").unwrap()
});

static RE_CN_PHONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\+?86)?1[3-9]\d{9}$").unwrap()
});

static ZH_PINYIN_COLLATOR: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
    Collator::try_new(locale!("zh-u-co-pinyin").into(), CollatorOptions::default())
        .expect("初始化 ICU4X 中文拼音排序器失败")
});

/// 按国标汉语拼音字典序比较两个字符串（阿 < 白 < 陈 < 李 < 王 < 张）
pub fn compare_zh_pinyin(a: &str, b: &str) -> Ordering {
    ZH_PINYIN_COLLATOR.compare(a, b)
}

/// 判断字符串是否包含中日韩表意文字
pub fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c))
}

/// 提取混合字符串的拼音首字母缩写（例如 `2026补贴明细` -> `2026btmx`，`实发金额` -> `sfje`）
pub fn pinyin_initials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if let Some(py) = ch.to_pinyin() {
            out.push_str(py.first_letter());
        }
    }
    out
}

/// 提取混合字符串的无声调全拼（例如 `补贴明细` -> `butiemingxi`）
pub fn pinyin_full(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if let Some(py) = ch.to_pinyin() {
            out.push_str(py.plain());
        }
    }
    out
}

/// 支持原文字串、拼音首字母、全拼的三路即时匹配
pub fn matches_pinyin_query(
    display: &str,
    initials: &str,
    full_pinyin: &str,
    raw_query: &str,
) -> bool {
    let q = raw_query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    display.to_lowercase().contains(&q) || initials.contains(&q) || full_pinyin.contains(&q)
}

/// 计算单行视觉字符宽度（中文宽字符计 2，ASCII 计 1），用于自适应列宽估算
pub fn visual_char_width(s: &str) -> usize {
    s.chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

/// 中式语义行数表达（告别老外 42.8K，采用 4.2 万行 / 1.2 亿行）
pub fn format_cn_rows(count: u64) -> String {
    if count < 10_000 {
        format!("{} 行", format_with_commas(count))
    } else if count < 100_000_000 {
        let wan = count as f64 / 10_000.0;
        if (wan - wan.round()).abs() < 0.05 || wan >= 100.0 {
            format!("{:.0} 万行", wan)
        } else {
            format!("{:.1} 万行", wan)
        }
    } else {
        let yi = count as f64 / 100_000_000.0;
        format!("{:.2} 亿行", yi)
    }
}

pub fn format_with_commas(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut parts = Vec::new();
    while n > 0 {
        if n >= 1000 {
            parts.push(format!("{:03}", n % 1000));
        } else {
            parts.push(n.to_string());
        }
        n /= 1000;
    }
    parts.reverse();
    parts.join(",")
}

/// 随真实时段变化的温润开场问候（克制不腻）
pub fn greeting_for_now() -> &'static str {
    let hour = Local::now().hour();
    match hour {
        5..=10 => "早安，今天先审阅哪份数据？",
        11..=13 => "午安，把文件拖入画卷，或直接在下方吩咐。",
        14..=18 => "下午好，需要核对或整理哪份账册？",
        19..=22 => "晚上好，繁琐的比对与清洗交给我吧。",
        _ => "夜深了，把台账交给我整理就好。",
    }
}

/// 有人情味的相对时间表达
pub fn format_warm_time(ts_secs: i64) -> String {
    let now = Local::now();
    let Some(dt) = Local.timestamp_opt(ts_secs, 0).single() else {
        return "早些时候".to_string();
    };
    let diff = now.signed_duration_since(dt);
    if diff.num_seconds() < 60 {
        "刚才".to_string()
    } else if diff.num_minutes() < 60 {
        format!("{} 分钟前", diff.num_minutes())
    } else if dt.date_naive() == now.date_naive() {
        format!("今天 {:02}:{:02}", dt.hour(), dt.minute())
    } else if (now.date_naive() - dt.date_naive()).num_days() == 1 {
        match dt.hour() {
            0..=11 => "昨天上午".to_string(),
            12..=17 => "昨天下午".to_string(),
            _ => "昨天傍晚".to_string(),
        }
    } else if diff.num_days() < 7 {
        format!("{} 天前", diff.num_days())
    } else {
        dt.format("%m月%d日").to_string()
    }
}

/// 审计账本专用双轨时间戳：返回 `(精确时分秒 "17:24:09", 日期分组 "今天 · 12月01日")`
pub fn format_audit_timestamp(ts_secs: i64) -> (String, String) {
    let now = Local::now();
    let Some(dt) = Local.timestamp_opt(ts_secs, 0).single() else {
        return ("--:--:--".to_string(), "未知日期".to_string());
    };
    let clock = dt.format("%H:%M:%S").to_string();
    let day_label = if dt.date_naive() == now.date_naive() {
        format!("今天 · {}", dt.format("%m月%d日"))
    } else if (now.date_naive() - dt.date_naive()).num_days() == 1 {
        format!("昨天 · {}", dt.format("%m月%d日"))
    } else {
        dt.format("%Y-%m-%d").to_string()
    };
    (clock, day_label)
}

/// 自动判定列敏感级别（结合中文高敏列名特征与样本形态）
pub fn classify_column_sensitivity(col_name: &str, samples: &[String]) -> SensitivityLevel {
    if RE_SECRET_COL.is_match(col_name) {
        return SensitivityLevel::Secret;
    }
    for s in samples.iter().take(12) {
        let trimmed = s.trim();
        if RE_CN_ID.is_match(trimmed) || RE_CN_PHONE.is_match(trimmed) {
            return SensitivityLevel::Secret;
        }
    }
    if RE_SENSITIVE_COL.is_match(col_name) {
        return SensitivityLevel::Sensitive;
    }
    SensitivityLevel::Public
}

/// 全屏册页画卷微缩剪影中的涉密值柔化（如 `王建国` -> `王··`，`330106...341X` -> `3301··`）
pub fn soften_secret_preview(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "—".to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 1 {
        return "·".to_string();
    }
    if chars.len() <= 4 {
        let mut out = String::new();
        out.push(chars[0]);
        for _ in 1..chars.len().min(3) {
            out.push('·');
        }
        return out;
    }
    let prefix: String = chars.iter().take(4).collect();
    format!("{}··", prefix)
}
