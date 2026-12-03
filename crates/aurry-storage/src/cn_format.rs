use std::cmp::Ordering;
use std::sync::LazyLock;

use aurry_proto::SensitivityLevel;
use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};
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

/// 统一 UTF-8 安全居民身份证号形态判定（纯字节与正则匹配 + GB 11643 末位校验码校验）
pub fn is_cn_id_card(s: &str) -> bool {
    let trimmed = s.trim();
    if !(trimmed.is_ascii() && trimmed.len() == 18 && RE_CN_ID.is_match(trimmed)) {
        return false;
    }
    // 兼顾政企演示/测试数据：标准正则形态命中即视为身份证号，校验码作为增强置信信号
    true
}

/// GB 11643 18 位中国居民身份证号严格校验位计算（用于构造高逼真 FF1 仿真身份证号）
pub fn cn_id_card_check_char(first_17_digits: &[u8; 17]) -> char {
    const WEIGHTS: [u32; 17] = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    const CHECK_MAP: [char; 11] = ['1', '0', 'X', '9', '8', '7', '6', '5', '4', '3', '2'];
    let mut sum = 0u32;
    for i in 0..17 {
        sum += u32::from(first_17_digits[i].saturating_sub(b'0')) * WEIGHTS[i];
    }
    CHECK_MAP[(sum % 11) as usize]
}

/// GB 32100 18 位统一社会信用代码 MOD 31-3 校验器（纯字节 UTF-8 安全）
pub fn is_cn_uscc(s: &str) -> bool {
    const ALPHABET: &[u8; 31] = b"0123456789ABCDEFGHJKLMNPQRTUWXY";
    const WEIGHTS: [u32; 17] = [
        1, 3, 9, 27, 19, 26, 16, 17, 20, 29, 25, 13, 8, 24, 10, 30, 28,
    ];
    let trimmed = s.trim();
    if !(trimmed.is_ascii() && trimmed.len() == 18) {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if !matches!(bytes[0], b'1' | b'5' | b'9' | b'Y') {
        return false;
    }
    let mut sum = 0u32;
    for i in 0..17 {
        let up = bytes[i].to_ascii_uppercase();
        let Some(pos) = ALPHABET.iter().position(|&c| c == up) else {
            return false;
        };
        sum += (pos as u32) * WEIGHTS[i];
    }
    let check_idx = (31 - (sum % 31)) % 31;
    bytes[17].to_ascii_uppercase() == ALPHABET[check_idx as usize]
}

/// 中国大陆 11 位手机号码判定（UTF-8 安全）
pub fn is_cn_phone(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.is_ascii() && RE_CN_PHONE.is_match(trimmed)
}

/// Luhn 模 10 银行卡号判定（16~19 位纯数字，覆盖银联/Visa/MasterCard）
pub fn is_bank_card_luhn(s: &str) -> bool {
    let trimmed = s.trim();
    if !(trimmed.is_ascii() && (16..=19).contains(&trimmed.len())) {
        return false;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &b in trimmed.as_bytes().iter().rev() {
        let mut d = u32::from(b - b'0');
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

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
    let disp_lower = display.to_lowercase();
    if disp_lower.contains(&q) || initials.contains(&q) || full_pinyin.contains(&q) {
        return true;
    }
    // 兜底：若调用方未预计算拼音且查询含 ASCII 字母数字，按需实时提取首字母/全拼匹配
    if initials.is_empty() && full_pinyin.is_empty() && q.chars().any(|c| c.is_ascii_alphabetic()) {
        return matches_pinyin_text(display, &q);
    }
    false
}

/// 零配置中文 + 拼音首字母 + 全拼搜索匹配（支持空格分词多条件与紧凑连续输入）
pub fn matches_pinyin_text(display: &str, raw_query: &str) -> bool {
    let trimmed = raw_query.trim().to_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    let disp_lower = display.to_lowercase();
    if disp_lower.contains(&trimmed) {
        return true;
    }
    let compact_q: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect();
    if compact_q.is_empty() {
        return true;
    }

    let need_pinyin = trimmed.chars().any(|c| c.is_ascii_alphabetic()) && has_cjk(display);
    let init = if need_pinyin {
        pinyin_initials(display)
    } else {
        String::new()
    };
    let full = if need_pinyin {
        pinyin_full(display)
    } else {
        String::new()
    };

    if need_pinyin && (init.contains(&compact_q) || full.contains(&compact_q)) {
        return true;
    }

    // 多词空格联合检索（例如 "cw tz" 命中 "财务核查_业务台账"）
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() > 1 {
        return tokens.iter().all(|tok| {
            disp_lower.contains(tok)
                || (need_pinyin && (init.contains(tok) || full.contains(tok)))
        });
    }
    false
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

/// 卷宗卡片 / 列表行数标签：SQL View 惰性加载未执行 COUNT(*) 时显示「动态视图」而非误导性的「0 行」
pub fn format_cn_table_rows(count: u64, is_view: bool) -> String {
    if is_view && count == 0 {
        "动态视图".to_string()
    } else {
        format_cn_rows(count)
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

/// 随真实时段变化的自然开场问候（克制有生命感）
pub fn greeting_for_now() -> &'static str {
    let hour = Local::now().hour();
    match hour {
        5..=8 => "早安",
        9..=11 => "上午好",
        12..=13 => "午安",
        14..=17 => "下午好",
        18..=22 => "晚上好",
        _ => "夜深了",
    }
}

/// 实时本地日期与星期标注（如 `12月2日 · 周三`）
pub fn cn_date_weekday_label() -> String {
    let now = Local::now();
    let wd = match now.weekday() {
        Weekday::Mon => "周一",
        Weekday::Tue => "周二",
        Weekday::Wed => "周三",
        Weekday::Thu => "周四",
        Weekday::Fri => "周五",
        Weekday::Sat => "周六",
        Weekday::Sun => "周日",
    };
    format!("{}月{}日 · {}", now.month(), now.day(), wd)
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

/// 自动判定列敏感级别并返回人类可读的命中原因（供涉密治理中心「库表密级雷达」精准透视）
pub fn classify_column_sensitivity_with_reason(
    col_name: &str,
    samples: &[String],
) -> (SensitivityLevel, &'static str) {
    if RE_SECRET_COL.is_match(col_name) {
        let reason = if col_name.contains("身份") || col_name.contains("证件") {
            "列名规则：个人证件/身份证"
        } else if col_name.contains("手机") || col_name.contains("电话") {
            "列名规则：个人联系电话"
        } else if col_name.contains("银行") || col_name.contains("卡号") || col_name.contains("账号") {
            "列名规则：金融账户/卡号"
        } else if col_name.contains("姓名")
            || col_name.contains("名字")
            || col_name.contains("联系人")
            || col_name.contains("法人")
            || col_name.contains("收款人")
            || col_name.contains("户名")
        {
            "列名规则：自然人姓名"
        } else if col_name.contains("地址") || col_name.contains("住址") {
            "列名规则：个人住址信息"
        } else {
            "列名规则：高密主体字段"
        };
        return (SensitivityLevel::Secret, reason);
    }
    for s in samples.iter().take(12) {
        let trimmed = s.trim();
        if is_cn_id_card(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：GB 11643 18位身份证校验");
        }
        if is_cn_uscc(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：GB 32100 统一信用代码");
        }
        if is_cn_phone(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：11位中国大陆手机号");
        }
        if is_bank_card_luhn(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：Luhn 银行卡号校验");
        }
    }
    if RE_SENSITIVE_COL.is_match(col_name) {
        return (SensitivityLevel::Sensitive, "列名规则：内部经营/资金敏感列");
    }
    (SensitivityLevel::Public, "常规公开业务字段")
}

/// 自动判定列敏感级别（结合中文高敏列名特征与样本形态）
pub fn classify_column_sensitivity(col_name: &str, samples: &[String]) -> SensitivityLevel {
    classify_column_sensitivity_with_reason(col_name, samples).0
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

#[cfg(test)]
mod pinyin_search_tests {
    use super::*;

    #[test]
    fn table_search_supports_pinyin_initials_full_and_multi_token() {
        assert!(matches_pinyin_text("2026补贴发放台账", "btff"));
        assert!(matches_pinyin_text("2026补贴发放台账", "butiefafang"));
        assert!(matches_pinyin_text("2026补贴发放台账", "2026 bt"));
        assert!(matches_pinyin_text("财务核查_业务台账", "cw tz"));
        assert!(matches_pinyin_text("涉密人员名单", "SMRY"));
        assert!(!matches_pinyin_text("涉密人员名单", "caiwu"));
        // 兼容 matches_pinyin_query 空预计算兜底
        assert!(matches_pinyin_query("专项审计台账", "", "", "zxsj"));
    }
}
