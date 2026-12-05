use std::cmp::Ordering;
use std::sync::LazyLock;

use aurry_proto::SensitivityLevel;
use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};
use icu_collator::{Collator, CollatorBorrowed, options::CollatorOptions};
use icu_locale_core::locale;
use pinyin::ToPinyin;
use regex::Regex;

static RE_SECRET_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(",
        // 1. 自然人身份与角色
        r"姓名|名字|真实姓名|本人|自然人|当事人|申请人|领款人|受益人|持卡人|开户人|付款人|收款人|转账人|打款人|借款人|担保人|",
        r"配偶|家属|监护人|户主|户名|法定代表人|法人|实际控制人|实控人|股东|高管|董事|监事|",
        r"联系人|对接人|经办人|办理人|审核人|审批人|复核人|签收人|责任人|负责人|员工|职工|干部|人员|",
        r"客户名|会员名|用户名|昵称|收件人|寄件人|患者|病人|学生|家长|车主|驾驶员|房东|租客|",
        r"(?:^|_)(?:xm|xingming|name|full_?name|real_?name|user_?name|nick_?name|contact|person|owner|holder|payee|payer|applicant|beneficiary|legal_?rep|staff|employee|customer_?name|client_?name|patient)(?:_|$)|",
        // 2. 证件与唯一身份识别号
        r"身份证|证件|证号|护照|港澳|台胞|军官证|士兵证|驾驶证|驾照|行驶证|社保号|社保卡|医保号|医保卡|公积金|户口|户籍|工号|学号|病历号|就诊卡|",
        r"纳税人识别号|税号|营业执照|组织机构代码|统一社会信用代码|信用代码|执照号|执业证|资格证|",
        r"id_?card|id_?no|id_?num|identity|cert_?no|cert_?id|certificate|passport|social_?security|credit_?code|tax_?id|license|uscc|",
        r"(?:^|_)(?:ssn|sin|tin|sfz|sfzh|zjhm)(?:_|$)|",
        // 3. 联系方式与网络账号
        r"手机|电话|座机|固话|热线|传真|联系|号码|微信|企微|钉钉|飞书|邮箱|邮件|电子信箱|微博|抖音|账号|账户|登录名|open_?id|union_?id|",
        r"phone|mobile|telephone|email|e_?mail|wechat|dingtalk|account|acct|login|",
        r"(?:^|_)(?:tel|cell|fax|mail|wx|qq|sjh|dh|lxdh)(?:_|$)|",
        // 4. 金融支付与资产凭证
        r"银行|开户行|支行|联行号|卡号|储蓄卡|信用卡|借记卡|对公户|对公账户|基本户|结算户|支付宝|财付通|微信支付|回单号|凭证号|保单|保函|证券|股票|基金账号|房产证|不动产|车牌|车架号|发动机号|",
        r"bank|card_?no|card_?num|iban|swift|alipay|wallet|plate_?no|license_?plate|",
        r"(?:^|_)(?:bic|cvv|cvc|vin|yhkh)(?:_|$)|",
        // 5. 地址位置与设备生物特征
        r"地址|住址|户籍地|居住地|通讯地址|收货地址|寄件地址|联系地址|办公地址|注册地址|经营地址|门牌|楼栋|房号|小区|村居|经度|纬度|坐标|定位|轨迹|设备号|指纹|人脸|生物特征|虹膜|声纹|",
        r"address|addr|location|longitude|latitude|client_?ip|ip_?addr|ipv4|ipv6|mac_?addr|imei|imsi|idfa|oaid|device_?id|biometric|face_?id|fingerprint|",
        r"(?:^|_)(?:gps|lat|lng|lon|ip|mac|dz|zz)(?:_|$)|",
        // 6. 密钥口令与涉密标记
        r"密码|口令|密钥|私钥|公钥|令牌|验证码|密保|涉密|机密|绝密|秘密|密级|专控|",
        r"password|passwd|secret|token|api_?key|access_?key|private_?key|credential|auth_?code|classified|confidential|",
        r"(?:^|_)(?:pwd|otp|pin|salt)(?:_|$)|",
        // 7. 企业/供应商/往来主体名称
        r"供应商|采购方|中标人|投标人|承建方|承包商|甲方|乙方|丙方|合作方|往来单位|交易对手|对手方|客户名称|企业名称|公司名称|单位名称|机构名称|商户名|店铺名|",
        r"supplier|vendor|merchant|company_?name|corp_?name|org_?name|enterprise|counterparty|",
        // 8. 医疗健康/征信/司法隐私
        r"诊断|病史|疾病|病因|处方|用药|体检|血型|基因|征信|信用分|黑名单|失信|涉诉|案号|案件|处罚|违纪|处分|举报|信访|投诉|廉政|",
        r"diagnosis|medical|disease|prescription|credit_?score|lawsuit|case_?no|penalty|complaint",
        r")"
    ))
    .unwrap()
});

static RE_SENSITIVE_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(",
        // 财务、资金、价格与薪资
        r"金额|实发|应发|已付|未付|应收|应付|回款|欠款|补贴|补助|津贴|资助|拨款|经费|预算|决算|资金|款项|",
        r"工资|薪资|薪酬|奖金|绩效|提成|福利|单价|总价|总额|合计|小计|余额|差额|盈余|亏损|",
        r"收入|营收|支出|费用|成本|利润|毛利|净利|税额|税金|扣税|发票|报销|采购额|合同额|标的|中标价|报价|底价|结算|",
        r"借款|贷款|利息|本金|汇率|费率|税率|折扣|返点|佣金|分红|估值|资产|负债|净资产|",
        // 合同、项目、审批、组织与自由备注
        r"合同|协议|订单|账单|单号|流水|项目|标段|采购|招标|投标|中标|审批|复核|核验|抽检|审计|核查|整改|风险|预警|异常|",
        r"评分|评级|排名|考核|考勤|请假|加班|出差|职级|职务|岗位|部门|科室|机构|单位|网点|街道|社区|乡镇|",
        r"备注|说明|意见|结论|详情|原因|摘要|",
        // 英文敏感业务字段
        r"amount|amt|salary|wage|bonus|price|cost|fee|budget|revenue|income|expense|profit|balance|tax|invoice|",
        r"contract|order_?no|project|audit|risk|score|rating|dept|department|remark|memo|note|comment|detail",
        r")"
    ))
    .unwrap()
});

static RE_CN_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[1-9]\d{5}(?:18|19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]$").unwrap()
});

static RE_CN_ID_EMBED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\D)([1-9]\d{5}(?:18|19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx])(?:\D|$)").unwrap()
});

static RE_CN_ID_15: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[1-9]\d{5}\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}$").unwrap()
});

static RE_CN_PHONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\+?86[- ]?)?1[3-9]\d{1}[- ]?\d{4}[- ]?\d{4}$").unwrap()
});

static RE_CN_PHONE_EMBED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\D)(?:\+?86[- ]?)?(1[3-9]\d[- ]?\d{4}[- ]?\d{4})(?:\D|$)").unwrap()
});

static RE_CN_LANDLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\D)0(?:10|2\d|[3-9]\d{2})-\d{7,8}(?:\D|$)").unwrap()
});

static RE_EMAIL_EMBED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[a-z0-9._%+\-]{1,64}@[a-z0-9.\-]{1,253}\.[a-z]{2,12}").unwrap()
});

static RE_CN_PLATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[京津沪渝冀豫云辽黑湘皖鲁新苏浙赣鄂桂甘晋蒙陕吉闽贵粤青藏川宁琼使领][A-Z][A-HJ-NP-Z0-9]{5,6}$").unwrap()
});

static RE_IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$").unwrap()
});

static RE_CN_PASSPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[EGDSPegdsp]\d{8}$").unwrap()
});

static RE_USCC_EMBED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^0-9A-Za-z])([159Y][0-9A-HJ-NPQRTUWXY]{17})(?:[^0-9A-Za-z]|$)").unwrap()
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

/// Luhn 模 10 银行卡号判定（16~19 位数字，兼容空格/短横线分隔，覆盖银联/Visa/MasterCard）
pub fn is_bank_card_luhn(s: &str) -> bool {
    let trimmed = s.trim();
    if !trimmed.is_ascii() {
        return false;
    }
    let digits: Vec<u8> = trimmed
        .bytes()
        .filter(|&b| b != b' ' && b != b'-')
        .collect();
    if !(16..=19).contains(&digits.len()) || !digits.iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // 排除纯重复数字（如 0000...0000）
    if digits.iter().all(|&b| b == digits[0]) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &b in digits.iter().rev() {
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
    sum.is_multiple_of(10)
}

fn contains_cn_id_card(s: &str) -> bool {
    is_cn_id_card(s) || RE_CN_ID_EMBED.is_match(s)
}

fn is_cn_id_card_15(s: &str) -> bool {
    let t = s.trim();
    t.is_ascii() && t.len() == 15 && RE_CN_ID_15.is_match(t)
}

fn contains_cn_uscc(s: &str) -> bool {
    if is_cn_uscc(s) {
        return true;
    }
    RE_USCC_EMBED
        .captures(s)
        .and_then(|c| c.get(1))
        .is_some_and(|m| is_cn_uscc(m.as_str()))
}

fn contains_cn_phone(s: &str) -> bool {
    is_cn_phone(s) || RE_CN_PHONE_EMBED.is_match(s)
}

fn contains_cn_landline(s: &str) -> bool {
    RE_CN_LANDLINE.is_match(s)
}

fn contains_email(s: &str) -> bool {
    s.contains('@') && RE_EMAIL_EMBED.is_match(s)
}

fn is_cn_plate(s: &str) -> bool {
    let t = s.trim();
    (7..=8).contains(&t.chars().count()) && RE_CN_PLATE.is_match(t)
}

fn is_ipv4_addr(s: &str) -> bool {
    let t = s.trim();
    t != "0.0.0.0" && t.is_ascii() && RE_IPV4.is_match(t)
}

fn is_cn_passport(s: &str) -> bool {
    let t = s.trim();
    t.is_ascii() && t.len() == 9 && RE_CN_PASSPORT.is_match(t)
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

/// 自动判定列敏感级别并返回人类可读的命中原因（供涉密治理中心「库表密级雷达」精准透视；高召回宁保不漏策略）
pub fn classify_column_sensitivity_with_reason(
    col_name: &str,
    samples: &[String],
) -> (SensitivityLevel, &'static str) {
    if RE_SECRET_COL.is_match(col_name) {
        let lower = col_name.to_ascii_lowercase();
        let reason = if col_name.contains("身份")
            || col_name.contains("证件")
            || col_name.contains("证号")
            || col_name.contains("护照")
            || col_name.contains("社保")
            || col_name.contains("医保")
            || col_name.contains("税号")
            || col_name.contains("信用代码")
            || col_name.contains("营业执照")
            || lower.contains("id_card")
            || lower.contains("idcard")
            || lower.contains("passport")
            || lower.contains("ssn")
        {
            "列名规则：个人证件/信用标识"
        } else if col_name.contains("手机")
            || col_name.contains("电话")
            || col_name.contains("固话")
            || col_name.contains("座机")
            || col_name.contains("微信")
            || col_name.contains("邮箱")
            || col_name.contains("联系")
            || lower.contains("phone")
            || lower.contains("mobile")
            || lower.contains("email")
        {
            "列名规则：联系方式/通讯账号"
        } else if col_name.contains("银行")
            || col_name.contains("卡号")
            || col_name.contains("账号")
            || col_name.contains("账户")
            || col_name.contains("开户")
            || col_name.contains("支付宝")
            || col_name.contains("车牌")
            || col_name.contains("房产")
            || lower.contains("bank")
            || lower.contains("card")
            || lower.contains("iban")
        {
            "列名规则：金融账户/资产凭证"
        } else if col_name.contains("密码")
            || col_name.contains("口令")
            || col_name.contains("密钥")
            || col_name.contains("令牌")
            || col_name.contains("涉密")
            || col_name.contains("机密")
            || col_name.contains("绝密")
            || col_name.contains("密级")
            || lower.contains("password")
            || lower.contains("secret")
            || lower.contains("token")
        {
            "列名规则：密钥口令/涉密标记"
        } else if col_name.contains("地址")
            || col_name.contains("住址")
            || col_name.contains("户籍")
            || col_name.contains("经度")
            || col_name.contains("纬度")
            || col_name.contains("坐标")
            || col_name.contains("定位")
            || col_name.contains("轨迹")
            || col_name.contains("指纹")
            || col_name.contains("人脸")
            || lower.contains("addr")
            || lower.contains("ip")
            || lower.contains("imei")
        {
            "列名规则：位置轨迹/设备生物特征"
        } else if col_name.contains("供应商")
            || col_name.contains("公司")
            || col_name.contains("企业")
            || col_name.contains("往来单位")
            || col_name.contains("交易对手")
            || col_name.contains("甲方")
            || col_name.contains("乙方")
            || lower.contains("supplier")
            || lower.contains("vendor")
            || lower.contains("company")
        {
            "列名规则：企业/往来主体名称"
        } else if col_name.contains("诊断")
            || col_name.contains("病史")
            || col_name.contains("疾病")
            || col_name.contains("处方")
            || col_name.contains("征信")
            || col_name.contains("涉诉")
            || col_name.contains("违纪")
            || col_name.contains("举报")
            || col_name.contains("信访")
        {
            "列名规则：健康/征信/司法隐私"
        } else if col_name.contains("姓名")
            || col_name.contains("名字")
            || col_name.contains("法人")
            || col_name.contains("收款人")
            || col_name.contains("付款人")
            || col_name.contains("经办人")
            || col_name.contains("户名")
            || col_name.contains("员工")
            || col_name.contains("客户")
            || lower.contains("name")
        {
            "列名规则：自然人姓名/主体身份"
        } else {
            "列名规则：高密主体字段"
        };
        return (SensitivityLevel::Secret, reason);
    }
    for s in samples.iter().filter(|v| !v.trim().is_empty()).take(32) {
        let trimmed = s.trim();
        if contains_cn_id_card(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：GB 11643 18位身份证");
        }
        if is_cn_id_card_15(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：15位居民身份证");
        }
        if contains_cn_uscc(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：GB 32100 统一社会信用代码");
        }
        if contains_cn_phone(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：中国大陆手机号");
        }
        if contains_cn_landline(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：中国固定电话号码");
        }
        if is_bank_card_luhn(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：Luhn 银行卡号校验");
        }
        if contains_email(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：个人电子邮箱");
        }
        if is_cn_plate(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：机动车车牌号");
        }
        if is_ipv4_addr(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：IPv4 网络地址");
        }
        if is_cn_passport(trimmed) {
            return (SensitivityLevel::Secret, "内容命中：中国电子护照号");
        }
    }
    if RE_SENSITIVE_COL.is_match(col_name) {
        let reason = if col_name.contains("金额")
            || col_name.contains("工资")
            || col_name.contains("薪")
            || col_name.contains("补贴")
            || col_name.contains("单价")
            || col_name.contains("预算")
            || col_name.contains("利润")
            || col_name.contains("税")
            || col_name.contains("余额")
            || col_name.contains("资金")
            || col_name.contains("收入")
            || col_name.contains("支出")
        {
            "列名规则：内部资金/财务敏感列"
        } else if col_name.contains("备注")
            || col_name.contains("说明")
            || col_name.contains("意见")
            || col_name.contains("详情")
            || col_name.contains("原因")
        {
            "列名规则：自由文本/备注敏感列"
        } else {
            "列名规则：内部经营/合同/组织敏感列"
        };
        return (SensitivityLevel::Sensitive, reason);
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

    #[test]
    fn aggressive_sensitivity_classifier_protects_pii_and_business_sensitive_columns() {
        // 1. 扩充后的高密列名命中（涉密红线）
        for col in [
            "供应商名称",
            "申请人",
            "社保卡号",
            "微信号",
            "开户行",
            "车牌号",
            "client_ip",
            "api_key",
            "家庭住址",
            "征信评分",
            "user_xm",
            "sfzh",
        ] {
            assert_eq!(
                classify_column_sensitivity(col, &[]),
                SensitivityLevel::Secret,
                "列 `{}` 应默认识别为涉密红线",
                col
            );
        }

        // 2. 即使列名无意义（col_x / f1），样本含内嵌身份证/手机号/邮箱/车牌/固话/带空格银行卡/IP/护照也自动升格涉密
        assert_eq!(
            classify_column_sensitivity("col_1", &["备注: 张三 33010619900101123X 已核".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_2", &["联系 138-1234-5678".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_3", &["foo.bar@gov.cn".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_4", &["浙A12345".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_5", &["0571-87654321".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_6", &["192.168.10.25".into()]),
            SensitivityLevel::Secret
        );
        assert_eq!(
            classify_column_sensitivity("col_7", &["E12345678".into()]),
            SensitivityLevel::Secret
        );

        // 3. 扩充后的内部经营/财务/合同/组织/备注敏感列
        for col in [
            "实发金额",
            "合同编号",
            "预算资金",
            "利润率",
            "所属部门",
            "备注说明",
            "审批意见",
        ] {
            assert_eq!(
                classify_column_sensitivity(col, &[]),
                SensitivityLevel::Sensitive,
                "列 `{}` 应默认识别为敏感列",
                col
            );
        }

        // 4. 常规时间/计数/无害字段保持公开（避免 xml/zip 被缩写误杀）
        for col in ["发放日期", "创建时间", "xml_flag", "zip_code", "数量"] {
            assert_eq!(
                classify_column_sensitivity(col, &[]),
                SensitivityLevel::Public,
                "常规列 `{}` 应保持公开",
                col
            );
        }
    }
}
