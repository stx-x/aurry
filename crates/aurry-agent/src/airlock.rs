use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs};
use std::str::FromStr;
use std::sync::LazyLock;

use aes::Aes128;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use anyhow::{Result, bail};
use aurry_proto::{
    AirlockDiffReport, AirlockDiffSegment, AirlockTokenMapping, SecurityPosture,
};
use aurry_storage::cn_format::{
    cn_id_card_check_char, is_bank_card_luhn, is_cn_id_card, is_cn_phone, is_cn_uscc,
};
use fpe::ff1::{FF1, FlexibleNumeralString};
use ipnet::IpNet;
use regex::Regex;
use uuid::Uuid;
use zeroize::Zeroizing;

static RE_STRUCTURED_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    // 匹配可能包含身份证号、统一社会信用代码、中国大陆手机号或 16~19 位银行卡号的连续 ASCII 串
    Regex::new(r"[0-9A-Za-z]{11,19}").unwrap()
});

const USCC_ALPHABET: &[u8; 31] = b"0123456789ABCDEFGHJKLMNPQRTUWXY";

/// 第一道铁闸：双域网络物理隔离闸（在真正建立任何 Socket 连接之前做硬核边界校验）
pub fn check_endpoint_network_gate(
    endpoint_url: &str,
    posture: SecurityPosture,
    intranet_cidrs: &[String],
) -> Result<()> {
    match posture {
        SecurityPosture::OfflineAirgap => {
            bail!("当前处于「纯离线熔断」护栏：已物理切断全部外部模型连接。如需使用本地推理，请切至「内网直连」并指向 127.0.0.1。");
        }
        SecurityPosture::PublicAirlock => {
            let parsed = reqwest::Url::parse(endpoint_url)
                .map_err(|e| anyhow::anyhow!("模型接口地址格式无效：{}", e))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                bail!("仅支持 HTTP / HTTPS 模型协议");
            }
            Ok(())
        }
        SecurityPosture::TrustedIntranet => {
            let parsed = reqwest::Url::parse(endpoint_url)
                .map_err(|e| anyhow::anyhow!("模型接口地址格式无效：{}", e))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                bail!("仅支持 HTTP / HTTPS 模型协议");
            }
            let Some(host) = parsed.host_str() else {
                bail!("接口地址缺少合法主机名");
            };
            let lower_host = host.to_ascii_lowercase();
            if lower_host == "localhost" || lower_host == "127.0.0.1" || lower_host == "::1" {
                return Ok(());
            }

            let nets: Vec<IpNet> = intranet_cidrs
                .iter()
                .filter_map(|s| IpNet::from_str(s.trim()).ok())
                .collect();
            let ip_allowed = |ip: IpAddr| -> bool {
                if ip.is_loopback() {
                    return true;
                }
                if nets.iter().any(|net| net.contains(&ip)) {
                    return true;
                }
                match ip {
                    IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
                    IpAddr::V6(v6) => v6.is_unique_local(),
                }
            };

            if let Ok(literal_ip) = IpAddr::from_str(host.trim_matches(['[', ']'])) {
                if ip_allowed(literal_ip) {
                    return Ok(());
                }
                bail!(
                    "「内网直连」铁闸已拦截公网地址 {}（不在本机或政务内网白名单网段内）",
                    literal_ip
                );
            }

            // 域名须经过真实 DNS 解析并校验全部解析 IP 均位于内网白名单，严防 DNS 重绑定绕过
            let port = parsed.port_or_known_default().unwrap_or(80);
            let addrs: Vec<IpAddr> = (host, port)
                .to_socket_addrs()
                .map_err(|_| {
                    anyhow::anyhow!(
                        "「内网直连」铁闸拒绝无法在内网解析的公网域名「{}」",
                        host
                    )
                })?
                .map(|sa| sa.ip())
                .collect();
            if addrs.is_empty() || !addrs.iter().all(|&ip| ip_allowed(ip)) {
                bail!(
                    "「内网直连」铁闸已阻断非内网域名「{}」（解析 IP 含公网地址）",
                    host
                );
            }
            Ok(())
        }
    }
}

/// 单次出境脱敏统计报告（供第四道铁闸写入 SHA-256 审计链与出境透视镜）
#[derive(Debug, Clone, Default)]
pub struct AirlockMaskStats {
    pub fpe_count: usize,
    pub entity_count: usize,
}

/// 第二 & 第三道铁闸：零真值出境双向可逆空气锁（NIST FF1 格式保持加密 + 单元边界代号化 + Aho-Corasick 自由文本扫盲）
pub struct AirlockSession {
    enabled: bool,
    /// 会话临时 128 位 AES 密钥（析构时由 `zeroize` 自动物理覆写清零，绝不落盘）
    key: Zeroizing<[u8; 16]>,
    /// 会话临时正数盲化缩放因子（CSPRNG 派生于 `[0.43, 0.87] ∪ [1.19, 2.71]`，析构自动清零）
    numeric_scale_bytes: Zeroizing<[u8; 8]>,
    /// 全局自由文本正向映射（仅收录安全非短纯数词，供 Aho-Corasick 扫盲）
    entity_fwd: HashMap<String, String>,
    /// 全量涉密单元正向映射（含数字、单字、长备注、邮箱等任意涉密列真值 -> `⟨密数_01⟩` / `⟨密值_01⟩`）
    cell_secret_fwd: HashMap<String, String>,
    /// 全量实体/单元逆向映射：`⟨人名_01⟩` / `⟨密数_01⟩` -> 真实敏感文本（100% 无损还原）
    entity_rev: HashMap<String, String>,
    /// 各类别单调递增编号计数器（杜绝跨轮重排与撞号）
    category_counters: HashMap<String, usize>,
    /// 实体正向多模式自动机（惰性编译，避免批量注册时 O(N²) 重复建表）
    entity_ac_fwd: Option<AhoCorasick>,
    /// 实体正向对应替换表
    entity_ac_repl: Vec<String>,
    /// Aho-Corasick 是否需在下次 `mask_outbound` 前重建
    ac_dirty: bool,
    /// FF1 原文 -> 密文映射
    fpe_fwd: HashMap<String, String>,
    /// FF1 密文 -> 原文精确反查表（兼作幂等防二次加密守卫）
    fpe_rev: HashMap<String, String>,
}

/// 涉密列值的语义类别推断（供单元边界代号化与 Python 出口清洗复用）
pub fn infer_secret_category_for_cell(col_name: &str, raw_val: &str) -> &'static str {
    let lower = col_name.to_ascii_lowercase();
    if col_name.contains("姓名")
        || col_name.contains("名字")
        || col_name.contains("联系人")
        || col_name.contains("法人")
        || col_name.contains("户主")
        || col_name.contains("收款人")
        || col_name.contains("户名")
        || lower.contains("name")
    {
        "人名"
    } else if col_name.contains("单位")
        || col_name.contains("公司")
        || col_name.contains("企业")
        || col_name.contains("机构")
        || col_name.contains("部门")
    {
        "单位"
    } else if col_name.contains("地址") || col_name.contains("住址") || lower.contains("addr") {
        "住址"
    } else if raw_val.contains('@') || col_name.contains("邮箱") || lower.contains("mail") {
        "邮箱"
    } else if is_numeric_like_cell(raw_val) {
        "密数"
    } else {
        "密值"
    }
}

fn is_numeric_like_cell(val: &str) -> bool {
    let clean = val
        .trim()
        .replace([',', '¥', '$', '￥', '%', ' ', '_'], "");
    if clean.is_empty() {
        return false;
    }
    let body = clean.strip_prefix('-').or_else(|| clean.strip_prefix('+')).unwrap_or(&clean);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// 判断一个涉密值是否适合纳入全局自由文本 Aho-Corasick（防止把 `"1"` / `"100"` 等短纯数误伤普通行数/年份）
fn is_safe_for_global_ac(clean: &str) -> bool {
    let chars = clean.chars().count();
    if chars < 2 || clean.starts_with('⟨') {
        return false;
    }
    // 纯 ASCII 数字或短小数：6 位以下跳过全局自由文本扫盲（但仍由单元边界精确代号化 + Python 词边界清洗 100% 保护）
    if clean
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-' || b == b',')
    {
        let digit_count = clean.bytes().filter(|b| b.is_ascii_digit()).count();
        return digit_count >= 6;
    }
    true
}

impl AirlockSession {
    /// 构建本轮会话的空气锁；`PublicAirlock` 模式下自动编译涉密列词典与用户自定义涉密词
    pub fn new(
        posture: SecurityPosture,
        secret_entities: &[(String, String)],
        custom_secret_terms: &[String],
    ) -> Self {
        let enabled = posture == SecurityPosture::PublicAirlock;
        let key = Zeroizing::new(*Uuid::new_v4().as_bytes());
        let scale_u64 = u64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().unwrap());
        let frac = (scale_u64 as f64) / (u64::MAX as f64);
        // 严格避开 1.0 附近区域，映射到 [0.43, 0.87] 或 [1.19, 2.71]，确保比例/排名/Z-score 不变而绝对值彻底不可逆推
        let scale_f64 = if frac < 0.5 {
            0.43 + (frac * 2.0) * (0.87 - 0.43)
        } else {
            1.19 + ((frac - 0.5) * 2.0) * (2.71 - 1.19)
        };
        let numeric_scale_bytes = Zeroizing::new(scale_f64.to_le_bytes());
        let mut session = Self {
            enabled,
            key,
            numeric_scale_bytes,
            entity_fwd: HashMap::new(),
            cell_secret_fwd: HashMap::new(),
            entity_rev: HashMap::new(),
            category_counters: HashMap::new(),
            entity_ac_fwd: None,
            entity_ac_repl: Vec::new(),
            ac_dirty: false,
            fpe_fwd: HashMap::new(),
            fpe_rev: HashMap::new(),
        };

        if !enabled {
            return session;
        }

        // 1. 优先注册用户显式维护的自定义涉密词（长词优先，防子串抢先命中）
        let mut sorted_terms: Vec<String> = custom_secret_terms
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        sorted_terms.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for term in sorted_terms {
            session.alloc_entity_token("密词", &term, true);
        }

        // 2. 注册当前库涉密列采样出的去重实体
        let mut sorted_entities: Vec<(String, String)> = secret_entities
            .iter()
            .filter(|(_, v)| is_safe_for_global_ac(v.trim()))
            .cloned()
            .collect();
        sorted_entities.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
        for (cat, val) in sorted_entities {
            let clean = val.trim().to_string();
            if is_cn_id_card(&clean)
                || is_cn_uscc(&clean)
                || is_cn_phone(&clean)
                || is_bank_card_luhn(&clean)
            {
                continue;
            }
            session.alloc_entity_token(&cat, &clean, true);
        }

        session.rebuild_ac_if_dirty();
        session
    }

    fn alloc_entity_token(&mut self, category: &str, clean: &str, register_in_global_ac: bool) -> String {
        if let Some(existing) = self.cell_secret_fwd.get(clean) {
            if register_in_global_ac && !self.entity_fwd.contains_key(clean) {
                self.entity_fwd.insert(clean.to_string(), existing.clone());
                self.ac_dirty = true;
            }
            return existing.clone();
        }
        if let Some(existing) = self.entity_fwd.get(clean) {
            self.cell_secret_fwd
                .insert(clean.to_string(), existing.clone());
            return existing.clone();
        }
        let c = self
            .category_counters
            .entry(category.to_string())
            .or_insert(0);
        *c += 1;
        let token = format!("⟨{}_{:02}⟩", category, *c);
        self.cell_secret_fwd.insert(clean.to_string(), token.clone());
        self.entity_rev.insert(token.clone(), clean.to_string());
        if register_in_global_ac {
            self.entity_fwd.insert(clean.to_string(), token.clone());
            self.ac_dirty = true;
        }
        token
    }

    fn rebuild_ac_if_dirty(&mut self) {
        if !self.ac_dirty {
            return;
        }
        self.ac_dirty = false;
        if self.entity_fwd.is_empty() {
            self.entity_ac_fwd = None;
            self.entity_ac_repl.clear();
            return;
        }
        let mut pairs: Vec<(String, String)> = self
            .entity_fwd
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        pairs.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
        let patterns: Vec<String> = pairs.iter().map(|(k, _)| k.clone()).collect();
        let replacements: Vec<String> = pairs.into_iter().map(|(_, v)| v).collect();
        if let Ok(ac) = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&patterns)
        {
            self.entity_ac_fwd = Some(ac);
            self.entity_ac_repl = replacements;
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 会话级临时盲化盐值（供加盐 SHA-256 跨表关联重合度分析与同构散列复用，绝不落盘）
    pub fn session_salt(&self) -> &[u8] {
        &*self.key
    }

    /// 获取本会话秘密数值盲化缩放因子 $\alpha \in [0.43, 0.87] \cup [1.19, 2.71]$
    pub fn numeric_scale(&self) -> f64 {
        f64::from_le_bytes(*self.numeric_scale_bytes)
    }

    /// 对涉密数值执行会话同构缩放盲化：保留 100% 排名/占比/增长率/Z-score/相关性，但彻底隐藏绝对真值
    pub fn blind_secret_number(&self, raw: f64) -> f64 {
        if !self.enabled || !raw.is_finite() {
            return raw;
        }
        let scaled = raw * self.numeric_scale();
        (scaled * 10_000.0).round() / 10_000.0
    }

    /// 在受信任本机域将盲化数值精确还原为真实量纲
    pub fn unblind_secret_number(&self, blinded: f64) -> f64 {
        if !self.enabled || !blinded.is_finite() {
            return blinded;
        }
        let scale = self.numeric_scale();
        if scale.abs() < f64::EPSILON {
            return blinded;
        }
        blinded / scale
    }

    /// 判断一个字面量是否为本会话合法签发的空气锁代号（`⟨人名_01⟩` 或 FF1 密文）；
    /// 若是则返回本地真实原文，供 SQL AST 策略闸门安全反向翻译；若是任意猜解明文则返回 `None` 触发拦截。
    pub fn resolve_known_token(&self, literal: &str) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let clean = literal.trim();
        if clean.is_empty() {
            return None;
        }
        if let Some(orig) = self.entity_rev.get(clean) {
            return Some(orig.clone());
        }
        if let Some(orig) = self.fpe_rev.get(clean) {
            return Some(orig.clone());
        }
        None
    }

    /// 供 RustPython 沙箱输入侧使用的「物理零明文」单元格同构映射：
    /// - 涉密纯数值列（非证件/手机号）执行保比例/保序秘密缩放（`blind_secret_number`），Python 算排名/占比/异常 Z-score 100% 精准且绝不触碰绝对真值；
    /// - 涉密文本/证件/姓名/地址/脏格式数值执行确定性会话代号/FF1 映射，彻底封杀 `ord()` / Base64 / 反转等侧信道。
    pub fn mask_secret_cell_for_python_vm(
        &mut self,
        col_name: &str,
        is_numeric: bool,
        raw_value: &str,
    ) -> String {
        if !self.enabled {
            return raw_value.to_string();
        }
        let clean = raw_value.trim();
        if clean.is_empty()
            || clean.eq_ignore_ascii_case("NULL")
            || clean == "—"
            || clean.starts_with('⟨')
        {
            return raw_value.to_string();
        }
        if is_numeric
            && !is_cn_id_card(clean)
            && !is_cn_phone(clean)
            && !is_bank_card_luhn(clean)
            && let Ok(num) = clean.parse::<f64>()
            && num.is_finite()
        {
            let blinded = self.blind_secret_number(num);
            return format_clean_float(blinded);
        }
        self.mask_secret_cell(col_name, raw_value)
    }

    /// 跨轮会话态势同步：更新开关状态而不轮换会话级 AES-FF1 密钥与已分配实体代号
    pub fn set_posture(&mut self, posture: SecurityPosture) {
        self.enabled = posture == SecurityPosture::PublicAirlock;
    }

    /// 跨轮增量注册用户新增的自定义涉密词（保持既有代号编号稳定不重排）
    pub fn register_custom_terms(&mut self, custom_secret_terms: &[String]) {
        if !self.enabled || custom_secret_terms.is_empty() {
            return;
        }
        let mut terms: Vec<String> = custom_secret_terms
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        terms.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for t in terms {
            self.alloc_entity_token("密词", &t, true);
        }
    }

    /// 运行期动态追加涉密实体（例如 SQL/画像工具新查询出的涉密列真值），确保零真值漏网
    pub fn register_entities(&mut self, entities: &[(String, String)]) {
        if !self.enabled || entities.is_empty() {
            return;
        }
        let mut sorted: Vec<(String, String)> = entities
            .iter()
            .filter(|(_, v)| is_safe_for_global_ac(v.trim()))
            .cloned()
            .collect();
        sorted.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));

        for (cat, val) in sorted {
            let clean = val.trim().to_string();
            // 结构化证件/手机/卡号优先交由 NIST FF1 加密处理，不重复走代号表
            if is_cn_id_card(&clean)
                || is_cn_uscc(&clean)
                || is_cn_phone(&clean)
                || is_bank_card_luhn(&clean)
            {
                continue;
            }
            self.alloc_entity_token(&cat, &clean, true);
        }
    }

    /// 单元边界铁闸：对任意标记为 `Secret` 的单元格（无论文本/数字/小数/单字/邮箱/超长备注/证件号）
    /// 直接在进入 LLM 上下文之前替换为可逆会话代号或 FF1 密文，彻底消除长度截断与数值漏网。
    pub fn mask_secret_cell(&mut self, col_name: &str, raw_value: &str) -> String {
        if !self.enabled {
            return raw_value.to_string();
        }
        let clean = raw_value.trim();
        if clean.is_empty()
            || clean.eq_ignore_ascii_case("NULL")
            || clean == "—"
            || clean.starts_with('⟨')
        {
            return raw_value.to_string();
        }
        if let Some(masked) = self.try_fpe_encrypt_structured(clean) {
            return masked;
        }
        if self.fpe_rev.contains_key(clean) {
            return clean.to_string();
        }
        let cat = infer_secret_category_for_cell(col_name, clean);
        let safe_for_ac = is_safe_for_global_ac(clean);
        self.alloc_entity_token(cat, clean, safe_for_ac)
    }

    /// Python 本地数据面出口清洗：对触及过涉密列的 `stdout` / `summary_markdown` 做全量脱敏，
    /// 同时覆盖自由文本实体、结构化证件与词边界精确匹配的涉密数值/短代码。
    pub fn mask_tainted_python_text(
        &mut self,
        text: &str,
        tainted_values: &[(String, String)],
    ) -> String {
        if !self.enabled || text.is_empty() {
            return text.to_string();
        }
        // 先为全部污点值分配确定性会话代号（非短纯数同步入全局 AC）
        let mut boundary_only: Vec<(String, String)> = Vec::new();
        for (col_name, raw_val) in tainted_values {
            let clean = raw_val.trim();
            if clean.is_empty() || clean.eq_ignore_ascii_case("NULL") || clean == "—" {
                continue;
            }
            let tok = self.mask_secret_cell(col_name, clean);
            if tok != clean && !self.entity_fwd.contains_key(clean) && !self.fpe_fwd.contains_key(clean) {
                // 跳过单字符纯数字/标点以免破坏 Markdown 序号（如 `1.`），2 字符及以上的短码/数字一律按词边界替换
                if clean.chars().count() >= 2 {
                    boundary_only.push((clean.to_string(), tok));
                }
            }
        }
        let mut stats = AirlockMaskStats::default();
        let mut out = self.mask_outbound(text, &mut stats);

        if !boundary_only.is_empty() {
            boundary_only.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
            boundary_only.dedup_by(|a, b| a.0 == b.0);
            for (needle, tok) in &boundary_only {
                out = replace_with_token_boundary(&out, needle, tok);
            }
        }
        out
    }

    /// 精确清点一段出境文本中实际携带的 FF1 密文与实体代号次数（兼容单元边界预脱敏与流式出境脱敏）
    pub fn count_masked_tokens_in_text(&self, masked_text: &str) -> AirlockMaskStats {
        let mut stats = AirlockMaskStats::default();
        if !self.enabled || masked_text.is_empty() {
            return stats;
        }
        for ct in self.fpe_rev.keys() {
            let c = masked_text.matches(ct.as_str()).count();
            stats.fpe_count += c;
        }
        if masked_text.contains('⟨') {
            for tok in self.entity_rev.keys() {
                let c = masked_text.matches(tok.as_str()).count();
                stats.entity_count += c;
            }
        }
        stats
    }

    /// 导出当前空气锁生效的双向映射对照表（含全部 FF1 + 全局实体 + 单元边界涉密数值/短码）
    pub fn snapshot_mappings(&self) -> Vec<AirlockTokenMapping> {
        let mut out = Vec::new();
        for (orig, masked) in &self.fpe_fwd {
            let category = if is_cn_id_card(orig) {
                "身份证号"
            } else if is_cn_uscc(orig) {
                "统一信用代码"
            } else if is_cn_phone(orig) {
                "手机号"
            } else {
                "银行卡号"
            };
            out.push(AirlockTokenMapping {
                category: category.to_string(),
                original: orig.clone(),
                masked: masked.clone(),
                method: "NIST FF1".to_string(),
            });
        }
        for (orig, token) in &self.cell_secret_fwd {
            let category = token
                .trim_start_matches('⟨')
                .split('_')
                .next()
                .unwrap_or("密值")
                .to_string();
            let method = if self.entity_fwd.contains_key(orig) {
                "双向代号".to_string()
            } else {
                "单元隔离".to_string()
            };
            out.push(AirlockTokenMapping {
                category,
                original: orig.clone(),
                masked: token.clone(),
                method,
            });
        }
        out.sort_by(|a, b| a.category.cmp(&b.category).then(a.masked.cmp(&b.masked)));
        out
    }

    /// 出境加密脱敏（幂等）：先对结构化证件/手机/卡号做 FF1 格式保持加密，再经 Aho-Corasick 代号化涉密实体
    pub fn mask_outbound(&mut self, text: &str, stats: &mut AirlockMaskStats) -> String {
        if !self.enabled || text.is_empty() {
            return text.to_string();
        }
        self.rebuild_ac_if_dirty();

        // 阶段一：FF1 结构化敏感码可逆格式保持加密
        let mut after_fpe = String::with_capacity(text.len());
        let mut last = 0usize;
        for mat in RE_STRUCTURED_TOKEN.find_iter(text) {
            let raw = mat.as_str();
            if let Some(masked) = self.try_fpe_encrypt_structured(raw) {
                after_fpe.push_str(&text[last..mat.start()]);
                after_fpe.push_str(&masked);
                last = mat.end();
                stats.fpe_count += 1;
            }
        }
        after_fpe.push_str(&text[last..]);

        // 阶段二：Aho-Corasick 线性时间多模式实体代号化
        if let Some(ref ac) = self.entity_ac_fwd {
            let mut out = String::with_capacity(after_fpe.len());
            let mut cursor = 0usize;
            for mat in ac.find_iter(&after_fpe) {
                out.push_str(&after_fpe[cursor..mat.start()]);
                out.push_str(&self.entity_ac_repl[mat.pattern().as_usize()]);
                cursor = mat.end();
                stats.entity_count += 1;
            }
            out.push_str(&after_fpe[cursor..]);
            out
        } else {
            after_fpe
        }
    }

    /// 入境精准还原：将大模型返回的 SQL、工具参数或回答中的 FF1 密文与 `⟨人名_01⟩` / `⟨密数_01⟩` 代号无损还原为本地真值
    pub fn unmask_inbound(&self, text: &str) -> String {
        if !self.enabled || text.is_empty() {
            return text.to_string();
        }
        let mut out = text.to_string();

        // 1. 还原实体/单元代号 `⟨...⟩`
        if !self.entity_rev.is_empty() && out.contains('⟨') {
            for (tok, orig) in &self.entity_rev {
                if out.contains(tok) {
                    out = out.replace(tok, orig);
                }
            }
        }

        // 2. 还原 FF1 格式保持密文（身份证 / 手机 / 银行卡 / 统一信用代码）
        if !self.fpe_rev.is_empty() {
            for (ct, pt) in &self.fpe_rev {
                if out.contains(ct) {
                    out = out.replace(ct, pt);
                }
            }
        }
        out
    }

    fn try_fpe_encrypt_structured(&mut self, raw: &str) -> Option<String> {
        // 幂等保护：若已经是本会话 FF1 密文，绝不二次套娃加密
        if self.fpe_rev.contains_key(raw) {
            return None;
        }
        if let Some(existing) = self.fpe_fwd.get(raw) {
            return Some(existing.clone());
        }

        let encrypted = if is_cn_id_card(raw) {
            self.ff1_encrypt_cn_id(raw)?
        } else if is_cn_uscc(raw) {
            self.ff1_encrypt_uscc(raw)?
        } else if is_cn_phone(raw) {
            self.ff1_encrypt_cn_phone(raw)?
        } else if is_bank_card_luhn(raw) {
            self.ff1_encrypt_bank_card(raw)?
        } else {
            return None;
        };

        self.fpe_fwd.insert(raw.to_string(), encrypted.clone());
        self.fpe_rev.insert(encrypted.clone(), raw.to_string());
        Some(encrypted)
    }

    /// 18 位身份证号 FF1 加密：前 17 位经 NIST FF1 (radix=10) 加密，第 18 位按 GB 11643 校验码生成
    fn ff1_encrypt_cn_id(&self, raw: &str) -> Option<String> {
        let b = raw.as_bytes();
        if b.len() != 18 || !b[..17].iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let ff = FF1::<Aes128>::new(&*self.key, 10).ok()?;
        // 保留前 2 位省级码形态，加密后 15 位数字，确保输出为自然合法的 18 位身份证号形态
        let digits: Vec<u16> = b[2..17].iter().map(|&c| u16::from(c - b'0')).collect();
        let ct = ff
            .encrypt(b"aurry-cn-id-v4", &FlexibleNumeralString::from(digits))
            .ok()?;
        let ct_digits: Vec<u16> = Vec::from(ct);
        let mut first17 = [b'0'; 17];
        first17[0] = b[0];
        first17[1] = b[1];
        for (i, d) in ct_digits.into_iter().take(15).enumerate() {
            first17[2 + i] = b'0' + (d as u8);
        }
        let chk = cn_id_card_check_char(&first17);
        let mut out = String::with_capacity(18);
        for &c in &first17 {
            out.push(c as char);
        }
        out.push(chk);
        Some(out)
    }

    /// 11 位中国大陆手机号 FF1 加密：保留 `1[3-9]` 号段头，后 9 位经 FF1 (radix=10) 可逆加密
    fn ff1_encrypt_cn_phone(&self, raw: &str) -> Option<String> {
        let stripped = raw.strip_prefix("+86").or_else(|| raw.strip_prefix("86")).unwrap_or(raw);
        let b = stripped.as_bytes();
        if b.len() != 11 || !b.iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let ff = FF1::<Aes128>::new(&*self.key, 10).ok()?;
        let digits: Vec<u16> = b[2..11].iter().map(|&c| u16::from(c - b'0')).collect();
        let ct = ff
            .encrypt(b"aurry-cn-mob-v4", &FlexibleNumeralString::from(digits))
            .ok()?;
        let ct_digits: Vec<u16> = Vec::from(ct);
        let mut out = String::with_capacity(11);
        out.push(b[0] as char);
        out.push(b[1] as char);
        for d in ct_digits {
            out.push((b'0' + d as u8) as char);
        }
        Some(out)
    }

    /// 16~19 位银行卡号 FF1 加密：保留前 4 位发卡行 BIN，后段经 FF1 (radix=10) 加密
    fn ff1_encrypt_bank_card(&self, raw: &str) -> Option<String> {
        let b = raw.as_bytes();
        if b.len() < 16 || !b.iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let ff = FF1::<Aes128>::new(&*self.key, 10).ok()?;
        let digits: Vec<u16> = b[4..].iter().map(|&c| u16::from(c - b'0')).collect();
        let ct = ff
            .encrypt(b"aurry-bank-v4", &FlexibleNumeralString::from(digits))
            .ok()?;
        let ct_digits: Vec<u16> = Vec::from(ct);
        let mut out = String::with_capacity(b.len());
        for &c in &b[..4] {
            out.push(c as char);
        }
        for d in ct_digits {
            out.push((b'0' + d as u8) as char);
        }
        Some(out)
    }

    /// GB 32100 18 位统一社会信用代码 FF1 加密（radix=31，完全遵循国标字符集）
    fn ff1_encrypt_uscc(&self, raw: &str) -> Option<String> {
        let b = raw.as_bytes();
        if b.len() != 18 {
            return None;
        }
        let ff = FF1::<Aes128>::new(&*self.key, 31).ok()?;
        let mut nums = Vec::with_capacity(16);
        for &ch in &b[2..18] {
            let up = ch.to_ascii_uppercase();
            let pos = USCC_ALPHABET.iter().position(|&c| c == up)?;
            nums.push(pos as u16);
        }
        let ct = ff
            .encrypt(b"aurry-uscc-v4", &FlexibleNumeralString::from(nums))
            .ok()?;
        let ct_nums: Vec<u16> = Vec::from(ct);
        let mut out = String::with_capacity(18);
        out.push(b[0].to_ascii_uppercase() as char);
        out.push(b[1].to_ascii_uppercase() as char);
        for n in ct_nums {
            out.push(USCC_ALPHABET[(n as usize) % 31] as char);
        }
        Some(out)
    }

    /// 第三道铁闸——骨骼克隆仿真样表：保留前 `max_rows` 行的真实表头与合并/空行几何骨骼，
    /// 将所有涉密单元格替换为仿真数据后才允许出境供公网模型编写 Python 清洗脚本
    pub fn build_shadow_mock_preview(
        &mut self,
        headers: &[String],
        rows: &[Vec<String>],
        max_rows: usize,
        stats: &mut AirlockMaskStats,
    ) -> String {
        let mut lines = Vec::new();
        if !headers.is_empty() {
            lines.push(format!("表头: {}", headers.join(" | ")));
        }
        for (ri, row) in rows.iter().take(max_rows).enumerate() {
            let masked_cells: Vec<String> = row
                .iter()
                .map(|cell| self.mask_outbound(cell, stats))
                .collect();
            lines.push(format!("第{}行: {}", ri + 1, masked_cells.join(" | ")));
        }
        lines.join("\n")
    }
}

/// 流式 SSE UTF-8 字符边界安全入境解码器（带 48 字节尾缓冲，防止跨分包切断 `⟨人名_01⟩` 或 18 位密文）
pub struct StreamingAirlockDecoder {
    pending: String,
}

impl StreamingAirlockDecoder {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
        }
    }

    pub fn push_chunk(&mut self, chunk: &str, session: &AirlockSession) -> String {
        if !session.is_enabled() {
            return chunk.to_string();
        }
        self.pending.push_str(chunk);
        // 保留尾部最多 36 字节（严格对齐 UTF-8 字符边界）等待后续分包凑齐潜在完整 Token
        const HOLD_TAIL_BYTES: usize = 36;
        if self.pending.len() <= HOLD_TAIL_BYTES {
            return String::new();
        }
        let mut split_at = self.pending.len() - HOLD_TAIL_BYTES;
        while split_at > 0 && !self.pending.is_char_boundary(split_at) {
            split_at -= 1;
        }
        // 1. 若切点恰好落在未闭合的 `⟨...` 内部，回退到 `⟨` 之前避免腰斩实体代号
        if let Some(open_pos) = self.pending[..split_at].rfind('⟨') {
            let after_open = &self.pending[open_pos..split_at];
            if !after_open.contains('⟩') {
                split_at = open_pos;
            }
        }
        // 2. 若切点落在连续 ASCII 字母/数字串中间，回退到该串起点，避免腰斩 11~19 位 FF1 密文
        while split_at > 0
            && self.pending.as_bytes()[split_at - 1].is_ascii_alphanumeric()
            && self
                .pending
                .as_bytes()
                .get(split_at)
                .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            split_at -= 1;
        }
        if split_at == 0 {
            return String::new();
        }
        let emit_raw: String = self.pending.drain(..split_at).collect();
        session.unmask_inbound(&emit_raw)
    }

    pub fn flush(&mut self, session: &AirlockSession) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let rest = std::mem::take(&mut self.pending);
        session.unmask_inbound(&rest)
    }
}

impl Default for StreamingAirlockDecoder {
    fn default() -> Self {
        Self::new()
    }
}

fn format_clean_float(v: f64) -> String {
    let s = format!("{:.4}", v);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 词边界精确替换（不误伤更长数字/字母串内部子串，供 Python 涉密数值/短码出口清洗使用）
fn replace_with_token_boundary(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !haystack.contains(needle) {
        return haystack.to_string();
    }
    let is_word_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let needle_bytes = needle.as_bytes();
    let check_left = needle_bytes.first().copied().is_some_and(is_word_byte);
    let check_right = needle_bytes.last().copied().is_some_and(is_word_byte);

    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    let bytes = haystack.as_bytes();
    while let Some(rel) = haystack[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        let left_ok = !check_left || start == 0 || !is_word_byte(bytes[start - 1]);
        let right_ok = !check_right || end >= bytes.len() || !is_word_byte(bytes[end]);
        if left_ok && right_ok {
            out.push_str(&haystack[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            out.push_str(&haystack[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
}

/// 线性时间 O(N) 计算文本中的高亮 UTF-8 字节区间（彻底取代每帧 O((N+M)·D) 字符级 Diff）
pub fn find_highlight_spans(text: &str, needles: &[&str]) -> Vec<(usize, usize)> {
    if text.is_empty() || needles.is_empty() {
        return Vec::new();
    }
    let mut filtered: Vec<&str> = needles
        .iter()
        .copied()
        .filter(|s| !s.is_empty() && text.contains(s))
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }
    filtered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    filtered.dedup();
    let Ok(ac) = AhoCorasickBuilder::new()
        .match_kind(MatchKind::LeftmostLongest)
        .build(&filtered)
    else {
        return Vec::new();
    };
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for mat in ac.find_iter(text) {
        let s = mat.start();
        let e = mat.end();
        if s < e && text.is_char_boundary(s) && text.is_char_boundary(e) {
            if let Some(last) = spans.last_mut()
                && last.1 == s
            {
                last.1 = e;
            } else {
                spans.push((s, e));
            }
        }
    }
    spans
}

/// 为单段对齐的明文/密文生成预计算高亮对照卡（O(N) 一次算出，UI 渲染 0ms）
pub fn build_diff_segment(
    source_tag: impl Into<String>,
    before_text: String,
    after_text: String,
    mappings: &[AirlockTokenMapping],
) -> AirlockDiffSegment {
    let orig_needles: Vec<&str> = mappings.iter().map(|m| m.original.as_str()).collect();
    let mask_needles: Vec<&str> = mappings.iter().map(|m| m.masked.as_str()).collect();
    let before_spans = find_highlight_spans(&before_text, &orig_needles);
    let after_spans = find_highlight_spans(&after_text, &mask_needles);
    let hit_count = after_spans.len().max(before_spans.len());
    AirlockDiffSegment {
        source_tag: source_tag.into(),
        before_text,
        after_text,
        before_spans,
        after_spans,
        hit_count,
    }
}

/// 涉密治理中心「实时脱敏沙盘实测引擎」：纯本机内存执行出境加密 + 逐字符流式无损还原验证
pub fn simulate_airlock_mask(
    sample_text: &str,
    posture: SecurityPosture,
    secret_entities: &[(String, String)],
    custom_secret_terms: &[String],
) -> (AirlockDiffReport, bool) {
    let mut session = AirlockSession::new(posture, secret_entities, custom_secret_terms);
    let mut stats = AirlockMaskStats::default();
    let masked = session.mask_outbound(sample_text, &mut stats);

    let mut decoder = StreamingAirlockDecoder::new();
    let mut restored = String::new();
    for ch in masked.chars() {
        let mut buf = [0u8; 4];
        restored.push_str(&decoder.push_chunk(ch.encode_utf8(&mut buf), &session));
    }
    restored.push_str(&decoder.flush(&session));
    let roundtrip_ok = restored == sample_text;

    // 仅保留本次样本中实际命中的映射项，让对照表干干净净、一目了然
    let mappings: Vec<AirlockTokenMapping> = session
        .snapshot_mappings()
        .into_iter()
        .filter(|m| sample_text.contains(&m.original) || masked.contains(&m.masked))
        .collect();
    let segments = if sample_text.trim().is_empty() {
        Vec::new()
    } else {
        vec![build_diff_segment(
            "沙盘实测样本",
            sample_text.to_string(),
            masked.clone(),
            &mappings,
        )]
    };

    (
        AirlockDiffReport {
            before_preview: sample_text.to_string(),
            after_preview: masked,
            fpe_count: stats.fpe_count,
            entity_count: stats.entity_count,
            mappings,
            posture,
            segments,
        },
        roundtrip_ok,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate1_enforces_airgap_and_intranet_whitelist() {
        let cidrs = vec!["127.0.0.0/8".into(), "10.0.0.0/8".into()];
        assert!(
            check_endpoint_network_gate(
                "https://api.deepseek.com/v1",
                SecurityPosture::OfflineAirgap,
                &cidrs
            )
            .is_err()
        );
        assert!(
            check_endpoint_network_gate(
                "http://127.0.0.1:11434/v1",
                SecurityPosture::TrustedIntranet,
                &cidrs
            )
            .is_ok()
        );
        assert!(
            check_endpoint_network_gate(
                "http://10.20.30.40:8000/v1",
                SecurityPosture::TrustedIntranet,
                &cidrs
            )
            .is_ok()
        );
        assert!(
            check_endpoint_network_gate(
                "https://8.8.8.8/v1",
                SecurityPosture::TrustedIntranet,
                &cidrs
            )
            .is_err()
        );
    }

    #[test]
    fn gate3_fpe_and_aho_corasick_roundtrip_and_stream_boundary() {
        let entities = vec![
            ("人名".into(), "王建国".into()),
            ("单位".into(), "西湖区财政局".into()),
        ];
        let custom = vec!["星火专项工程".into()];
        let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &entities, &custom);
        let mut stats = AirlockMaskStats::default();

        let original = "请核查王建国（身份证 33010619880101123X，手机 13812345678）在西湖区财政局的星火专项工程补贴明细";
        let masked = airlock.mask_outbound(original, &mut stats);

        assert!(!masked.contains("王建国"));
        assert!(!masked.contains("33010619880101123X"));
        assert!(!masked.contains("13812345678"));
        assert!(!masked.contains("西湖区财政局"));
        assert!(!masked.contains("星火专项工程"));
        assert_eq!(stats.fpe_count, 2);
        assert_eq!(stats.entity_count, 3);

        // 全量还原
        assert_eq!(airlock.unmask_inbound(&masked), original);

        // 极端逐字符流式分包（专门验证中文多字节与 ⟨人名_01⟩ 跨包不断词）
        let mut dec = StreamingAirlockDecoder::new();
        let mut reassembled = String::new();
        for ch in masked.chars() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            reassembled.push_str(&dec.push_chunk(s, &airlock));
        }
        reassembled.push_str(&dec.flush(&airlock));
        assert_eq!(reassembled, original);
    }
}
