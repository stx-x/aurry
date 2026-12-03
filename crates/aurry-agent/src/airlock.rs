use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs};
use std::str::FromStr;
use std::sync::LazyLock;

use aes::Aes128;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use anyhow::{Result, bail};
use aurry_proto::{AirlockDiffReport, AirlockTokenMapping, SecurityPosture};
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

/// 第二 & 第三道铁闸：零真值出境双向可逆空气锁（NIST FF1 格式保持加密 + Aho-Corasick 实体代号化）
pub struct AirlockSession {
    enabled: bool,
    /// 会话临时 128 位 AES 密钥（析构时由 `zeroize` 自动物理覆写清零，绝不落盘）
    key: Zeroizing<[u8; 16]>,
    /// 实体正向映射：真实敏感文本 -> `⟨人名_01⟩` / `⟨密词_01⟩`
    entity_fwd: HashMap<String, String>,
    /// 实体逆向映射：`⟨人名_01⟩` -> 真实敏感文本
    entity_rev: HashMap<String, String>,
    /// 实体正向多模式自动机（线性时间扫描）
    entity_ac_fwd: Option<AhoCorasick>,
    /// 实体正向对应替换表
    entity_ac_repl: Vec<String>,
    /// FF1 密文 -> 原文精确反查表（确保含非标准校验位或跨表关联 100% 精确无损还原）
    fpe_fwd: HashMap<String, String>,
    fpe_rev: HashMap<String, String>,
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
        let mut session = Self {
            enabled,
            key,
            entity_fwd: HashMap::new(),
            entity_rev: HashMap::new(),
            entity_ac_fwd: None,
            entity_ac_repl: Vec::new(),
            fpe_fwd: HashMap::new(),
            fpe_rev: HashMap::new(),
        };

        if !enabled {
            return session;
        }

        let mut counters: HashMap<String, usize> = HashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        let mut replacements: Vec<String> = Vec::new();

        // 1. 优先注册用户显式维护的自定义涉密词（长词优先，防子串抢先命中）
        let mut sorted_terms: Vec<String> = custom_secret_terms
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        sorted_terms.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for term in sorted_terms {
            if session.entity_fwd.contains_key(&term) {
                continue;
            }
            let c = counters.entry("密词".to_string()).or_insert(0);
            *c += 1;
            let token = format!("⟨密词_{:02}⟩", *c);
            session.entity_fwd.insert(term.clone(), token.clone());
            session.entity_rev.insert(token.clone(), term.clone());
            patterns.push(term);
            replacements.push(token);
        }

        // 2. 注册当前库涉密列采样出的去重中文实体（人名 / 单位 / 住址）
        let mut sorted_entities: Vec<(String, String)> = secret_entities
            .iter()
            .filter(|(_, v)| v.trim().chars().count() >= 2)
            .cloned()
            .collect();
        sorted_entities.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
        for (cat, val) in sorted_entities {
            let clean = val.trim().to_string();
            if session.entity_fwd.contains_key(&clean) {
                continue;
            }
            let c = counters.entry(cat.clone()).or_insert(0);
            *c += 1;
            let token = format!("⟨{}_{:02}⟩", cat, *c);
            session.entity_fwd.insert(clean.clone(), token.clone());
            session.entity_rev.insert(token.clone(), clean.clone());
            patterns.push(clean);
            replacements.push(token);
        }

        if !patterns.is_empty()
            && let Ok(ac) = AhoCorasickBuilder::new()
                .match_kind(MatchKind::LeftmostLongest)
                .build(&patterns)
        {
            session.entity_ac_fwd = Some(ac);
            session.entity_ac_repl = replacements;
        }

        session
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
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
        let pairs: Vec<(String, String)> = custom_secret_terms
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| ("密词".to_string(), s))
            .collect();
        self.register_entities(&pairs);
    }

    /// 运行期动态追加涉密实体（例如 SQL/画像工具新查询出的涉密列真值），自动重建 Aho-Corasick 自动机，确保零真值漏网
    pub fn register_entities(&mut self, entities: &[(String, String)]) {
        if !self.enabled || entities.is_empty() {
            return;
        }
        let mut added = false;
        let mut counters: HashMap<String, usize> = HashMap::new();
        for tok in self.entity_fwd.values() {
            let cat = tok
                .trim_start_matches('⟨')
                .split('_')
                .next()
                .unwrap_or("涉密")
                .to_string();
            *counters.entry(cat).or_insert(0) += 1;
        }

        let mut sorted: Vec<(String, String)> = entities
            .iter()
            .filter(|(_, v)| {
                let t = v.trim();
                t.chars().count() >= 2 && !t.starts_with('⟨')
            })
            .cloned()
            .collect();
        sorted.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));

        for (cat, val) in sorted {
            let clean = val.trim().to_string();
            // 结构化证件/手机/卡号优先交由 NIST FF1 加密处理，不重复走代号表
            if is_cn_id_card(&clean) || is_cn_uscc(&clean) || is_cn_phone(&clean) {
                continue;
            }
            if self.entity_fwd.contains_key(&clean) {
                continue;
            }
            let c = counters.entry(cat.clone()).or_insert(0);
            *c += 1;
            let token = format!("⟨{}_{:02}⟩", cat, *c);
            self.entity_fwd.insert(clean.clone(), token.clone());
            self.entity_rev.insert(token, clean);
            added = true;
        }

        if added {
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
    }

    /// 导出当前空气锁生效的双向映射对照表（仅内存存活，供沉浸页脱敏对照与沙盘实测展示）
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
                method: "NIST FF1 格式保持加密".to_string(),
            });
        }
        for (orig, token) in &self.entity_fwd {
            let category = token
                .trim_start_matches('⟨')
                .split('_')
                .next()
                .unwrap_or("密词")
                .to_string();
            out.push(AirlockTokenMapping {
                category,
                original: orig.clone(),
                masked: token.clone(),
                method: "Aho-Corasick 代号化".to_string(),
            });
        }
        out.sort_by(|a, b| a.category.cmp(&b.category).then(a.masked.cmp(&b.masked)));
        out
    }

    /// 出境加密脱敏：先对结构化证件/手机/卡号做 FF1 格式保持加密，再经 Aho-Corasick 代号化涉密实体
    pub fn mask_outbound(&mut self, text: &str, stats: &mut AirlockMaskStats) -> String {
        if !self.enabled || text.is_empty() {
            return text.to_string();
        }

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

    /// 入境精准还原：将大模型返回的 SQL、工具参数或回答中的 FF1 密文与 `⟨人名_01⟩` 代号无损还原为本地真值
    pub fn unmask_inbound(&self, text: &str) -> String {
        if !self.enabled || text.is_empty() {
            return text.to_string();
        }
        let mut out = text.to_string();

        // 1. 还原实体代号 `⟨...⟩`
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

    (
        AirlockDiffReport {
            before_preview: sample_text.to_string(),
            after_preview: masked,
            fpe_count: stats.fpe_count,
            entity_count: stats.entity_count,
            mappings,
            posture,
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
