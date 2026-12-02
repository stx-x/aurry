use anyhow::Result;
use aurry_agent::{
    AirlockMaskStats, AirlockSession, StreamingAirlockDecoder, check_endpoint_network_gate,
    classify_sql_ast, parse_ai_suggestion_chips, run_cleaning_script,
};
use aurry_core::WorkbenchKernel;
use aurry_proto::{SecurityPosture, ToolRiskLevel};
use tempfile::tempdir;

/// 模块 F1：第一道铁闸（双域物理网络隔离）与第二道铁闸（SQL AST 风险分级与注入拦截）
#[test]
fn module_f1_network_gate_and_sql_ast_adversarial() {
    // 1. 纯离线熔断：连 127.0.0.1 亦必须物理拒绝
    assert!(
        check_endpoint_network_gate("http://127.0.0.1:11434/v1", SecurityPosture::OfflineAirgap, &[])
            .is_err()
    );
    assert!(
        check_endpoint_network_gate(
            "https://api.deepseek.com/v1",
            SecurityPosture::OfflineAirgap,
            &[]
        )
        .is_err()
    );

    // 2. 内网直连：放行 localhost / RFC1918 / 自定义政务网段，拦截公网 IP 与公网域名
    assert!(
        check_endpoint_network_gate(
            "http://127.0.0.1:11434/v1",
            SecurityPosture::TrustedIntranet,
            &[]
        )
        .is_ok()
    );
    assert!(
        check_endpoint_network_gate(
            "http://10.24.8.12:8000/v1",
            SecurityPosture::TrustedIntranet,
            &[]
        )
        .is_ok()
    );
    assert!(
        check_endpoint_network_gate(
            "http://100.64.12.8:8080/v1",
            SecurityPosture::TrustedIntranet,
            &["100.64.0.0/10".into()]
        )
        .is_ok()
    );
    assert!(
        check_endpoint_network_gate("https://8.8.8.8/v1", SecurityPosture::TrustedIntranet, &[])
            .is_err()
    );
    assert!(
        check_endpoint_network_gate(
            "https://nonexistent.invalid.public.example/v1",
            SecurityPosture::TrustedIntranet,
            &[]
        )
        .is_err()
    );

    // 3. 公网零真值脱敏：拒绝非法协议（file:// / ftp://），放行 https://
    assert!(
        check_endpoint_network_gate("file:///etc/passwd", SecurityPosture::PublicAirlock, &[])
            .is_err()
    );
    assert!(
        check_endpoint_network_gate(
            "https://api.deepseek.com/v1",
            SecurityPosture::PublicAirlock,
            &[]
        )
        .is_ok()
    );

    // 4. 第二道铁闸 SQL AST 对抗测试
    assert_eq!(
        classify_sql_ast("WITH t AS (SELECT 1 AS a) SELECT * FROM t").risk,
        ToolRiskLevel::L0ReadOnly
    );
    assert_eq!(
        classify_sql_ast("CREATE TABLE 汇总 AS SELECT 1 AS a").risk,
        ToolRiskLevel::L1Reversible
    );
    assert_eq!(
        classify_sql_ast("UPDATE 台账 SET 金额 = 100 WHERE 编号 = 1").risk,
        ToolRiskLevel::L2Destructive
    );
    assert_eq!(
        classify_sql_ast("DELETE FROM 台账 WHERE 编号 = 1").risk,
        ToolRiskLevel::L2Destructive
    );
    // 多语句注入、DROP TABLE、COPY 外泄、ATTACH 越权、TRUNCATE 必须全部定级为 L2 高危（严禁放行自动执行）！
    for malicious in [
        "SELECT 1; DROP TABLE 涉密台账;",
        "DROP TABLE 涉密台账",
        "COPY 涉密台账 TO '/tmp/leak.csv'",
        "ATTACH '/etc/passwd' AS x",
        "TRUNCATE TABLE 涉密台账",
    ] {
        let v = classify_sql_ast(malicious);
        assert_eq!(
            v.risk,
            ToolRiskLevel::L2Destructive,
            "危险 SQL 未被拦截定级为 L2: {} ({:?})",
            malicious,
            v
        );
    }
}

/// 模块 F2：第三道铁闸（50重叠涉密词 + 身份证/USCC/手机/银行卡 + 逐字符流式解码 100% 无损还原）
#[test]
fn module_f2_airlock_50_overlapping_terms_and_bytewise_streaming() {
    let mut custom_terms = vec![
        "杭州市西湖区".to_string(),
        "杭州市西湖区财政局".to_string(),
        "杭州市西湖区财政局专项督查组".to_string(),
        "钱塘江流域整治指挥部".to_string(),
    ];
    for i in 1..=46 {
        custom_terms.push(format!("绝密专班代号_{:02}号工程", i));
    }

    let entities = vec![
        ("人名".to_string(), "王建国".to_string()),
        ("人名".to_string(), "王建国同志".to_string()),
        ("单位".to_string(), "星河精密制造有限公司".to_string()),
    ];

    // 构造符合 GB 32100 模31校验位的合法 18 位统一社会信用代码
    let uscc_prefix = b"91330106MA27W1234";
    const USCC_ALPHA: &[u8; 31] = b"0123456789ABCDEFGHJKLMNPQRTUWXY";
    const USCC_WEIGHTS: [u32; 17] = [
        1, 3, 9, 27, 19, 26, 16, 17, 20, 29, 25, 13, 8, 24, 10, 30, 28,
    ];
    let uscc_sum: u32 = uscc_prefix
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            let p = USCC_ALPHA.iter().position(|&c| c == b).unwrap() as u32;
            p * USCC_WEIGHTS[i]
        })
        .sum();
    let uscc_chk = USCC_ALPHA[((31 - (uscc_sum % 31)) % 31) as usize] as char;
    let valid_uscc = format!("{}{}", std::str::from_utf8(uscc_prefix).unwrap(), uscc_chk);

    let mut session = AirlockSession::new(SecurityPosture::PublicAirlock, &entities, &custom_terms);
    let plaintext = format!(
        "核查对象：王建国同志（身份证 33010619850612341X，手机 13812345678，银行卡 6222021202001234567），\
         所属单位：星河精密制造有限公司（信用代码 {}），\
         牵头部门：杭州市西湖区财政局专项督查组 与 杭州市西湖区财政局，\
         项目代号：绝密专班代号_01号工程、绝密专班代号_46号工程。",
        valid_uscc
    );

    let mut stats = AirlockMaskStats::default();
    let outbound = session.mask_outbound(&plaintext, &mut stats);

    // 确认任何真值绝不出境
    for secret in [
        "王建国",
        "33010619850612341X",
        "13812345678",
        "6222021202001234567",
        valid_uscc.as_str(),
        "星河精密制造有限公司",
        "杭州市西湖区财政局",
        "绝密专班代号_01号工程",
        "绝密专班代号_46号工程",
    ] {
        assert!(
            !outbound.contains(secret),
            "真值「{}」泄漏至出境载荷: {}",
            secret,
            outbound
        );
    }
    assert!(stats.fpe_count >= 4, "FF1 加密次数应覆盖身份证/USCC/手机/银行卡");
    assert!(stats.entity_count >= 5, "实体代号化次数应命中重叠中文词");

    // 模拟大模型 SSE 最极端碎片化推送：每次只吐出 1 个字符，检验 StreamingAirlockDecoder 零截断无损还原
    let mut decoder = StreamingAirlockDecoder::default();
    let mut reconstructed = String::new();
    for ch in outbound.chars() {
        let mut buf = [0u8; 4];
        let piece = ch.encode_utf8(&mut buf);
        reconstructed.push_str(&decoder.push_chunk(piece, &session));
    }
    reconstructed.push_str(&decoder.flush(&session));

    assert_eq!(
        reconstructed, plaintext,
        "逐字符流式还原后必须与原始真值一字不差！"
    );
}

/// 模块 F3：第四道铁闸（SHA-256 防篡改出境审计链 — 直接篡改底层 SQLite 触发告警）
#[test]
fn module_f3_sha256_airlock_audit_chain_tamper_detection() -> Result<()> {
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    for i in 1..=5 {
        kernel.record_airlock_audit(
            "DeepSeek",
            "deepseek-chat",
            SecurityPosture::PublicAirlock,
            "https://api.deepseek.com/v1/chat/completions",
            false,
            None,
            i,
            i * 2,
            &format!("脱敏报文批次 #{}：⟨人名_01⟩ 汇总查询", i),
        )?;
    }

    let snap_ok = kernel.snapshot()?;
    assert_eq!(snap_ok.airlock_audit_logs.len(), 5);
    assert!(
        snap_ok.airlock_chain_intact,
        "未篡改的 5 条 SHA-256 哈希链必须校验通过"
    );

    // 模拟攻击者直接打开 SQLite 篡改第 3 条出境报文记录
    {
        let conn = rusqlite::Connection::open(&meta_path)?;
        conn.execute(
            "UPDATE airlock_outbound_logs SET masked_payload_preview = '被恶意篡改的伪造记录' WHERE id = 3",
            [],
        )?;
    }

    let snap_tampered = kernel.snapshot()?;
    assert!(
        !snap_tampered.airlock_chain_intact,
        "底层 SQLite 被篡改后 SHA-256 哈希链必须立即触发断裂告警！"
    );
    Ok(())
}

/// 模块 F4：内嵌 RustPython 冻结标准库沙箱 — 正常清洗 + 越权逃逸阻断 + 死循环超时防卡死
#[test]
fn module_f4_rustpython_sandbox_cleaning_and_escape_containment() -> Result<()> {
    // 1. 正常异形表清洗
    let headers = vec!["区域".into(), "金额".into()];
    let rows = vec![
        vec![" 西湖区 ".into(), "¥1,200.50元".into()],
        vec!["上城区".into(), "3,500".into()],
    ];
    let clean_code = r#"
import re
result_headers = ["区域", "净金额"]
result_rows = []
for r in rows:
    area = r[0].strip()
    num = re.sub(r"[^0-9.]", "", r[1])
    result_rows.append([area, num])
"#;
    let ok_res = run_cleaning_script(clean_code, headers.clone(), rows.clone(), 4)?;
    assert_eq!(ok_res.headers, vec!["区域", "净金额"]);
    assert_eq!(ok_res.rows[0], vec!["西湖区", "1200.50"]);

    // 2. 逃逸攻击：尝试读取 /etc/passwd 或 import os / subprocess
    let escape_open = run_cleaning_script(
        "f = open('/etc/passwd'); result_rows = [[f.read()]]",
        headers.clone(),
        rows.clone(),
        3,
    );
    assert!(escape_open.is_err(), "沙箱必须阻断 open() 读取宿主机文件");

    let escape_os = run_cleaning_script(
        "import os\nresult_rows = [[str(os.listdir('/'))]]",
        headers.clone(),
        rows.clone(),
        3,
    );
    assert!(escape_os.is_err(), "沙箱必须阻断访问 os 文件系统接口");

    // 3. 死循环超时熔断（验证后台线程在设定的 2 秒超时后迅速返回 Err，绝不挂死主进程）
    let t0 = std::time::Instant::now();
    let timeout_res = run_cleaning_script("while True:\n    pass\n", headers, rows, 2);
    assert!(timeout_res.is_err(), "无限循环脚本必须被超时熔断");
    assert!(
        t0.elapsed().as_millis() < 4_500,
        "超时熔断必须在限定时间内返回，实测 {}ms",
        t0.elapsed().as_millis()
    );
    Ok(())
}

/// 模块 F5：动态大模型建议 JSON 解析器极端容错测试
#[test]
fn module_f5_dynamic_llm_suggestion_parser_edge_cases() {
    // 1. Markdown 代码块 + 前后废话 + 超长标签截断
    let wrapped = "好的，根据当前表结构建议如下：\n```json\n[\n\
        {\"label\": \"按街道汇总补贴发放总额与均值对比明细\", \"prompt\": \"请按街道统计补贴总额\"},\n\
        {\"label\": \"核查重复身份证\", \"prompt\": \"找出身份证号重复的记录\"},\n\
        {\"label\": \"高额异常检测\", \"prompt\": \"筛选实发金额超过均值3倍的异常行\"},\n\
        {\"label\": \"多余第四条应截断\", \"prompt\": \"ignore\"}\n\
    ]\n```\n希望对您有帮助！";
    let chips = parse_ai_suggestion_chips(wrapped);
    assert_eq!(chips.len(), 3, "应精确提取前 3 枚建议");
    assert!(!chips[0].local_fast_path);
    assert!(chips[0].label.chars().count() <= 16);

    // 2. 畸形/空 JSON 绝不 panic，安全回退空列表交由本地快轨兜底
    assert!(parse_ai_suggestion_chips("这不是 JSON").is_empty());
    assert!(parse_ai_suggestion_chips("[{\"label\":\"\",\"prompt\":\"\"}]").is_empty());
}

/// 模块 F6：智能助手 & 涉密治理 v2 旗舰引擎端到端契约测试
/// 覆盖：脱敏实测沙盘、原生 GPU 图表推演、AI 实时视界(表排除与 CJK Token)、全库密级雷达、v2 配置向后兼容
#[test]
fn module_f6_v2_simulator_chart_lens_radar_and_pro_config() -> Result<()> {
    use aurry_agent::{
        build_context_lens_snapshot, estimate_cjk_tokens, infer_chart_spec_from_table,
        simulate_airlock_mask,
    };
    use aurry_proto::{
        AssistantStyle, FocusContext, LlmConfig, ReasoningEffort, SensitivityLevel,
        ToolApprovalMode, WorkbenchAction,
    };

    // 1. 零消耗脱敏实测沙盘：身份证 + 手机 + 银行卡 + 人名 + 自定义密词 100% 掩蔽 + 100% 流式无损还原
    let sample = "核查王建国（身份证 33010619850612341X，手机 13812345678，银行卡 6222021202001234567）在天穹一号专班的补贴明细。";
    let entities = vec![("人名".to_string(), "王建国".to_string())];
    let terms = vec!["天穹一号专班".to_string()];
    let (report, roundtrip_ok) =
        simulate_airlock_mask(sample, SecurityPosture::PublicAirlock, &entities, &terms);
    assert!(roundtrip_ok, "脱敏实测沙盘逐字符流式还原必须 100% 字节一致");
    assert!(report.fpe_count >= 3, "应命中身份证/手机/银行卡 FF1 加密");
    assert!(report.entity_count >= 2, "应命中人名与自定义密词代号替换");
    for leak in ["王建国", "33010619850612341X", "13812345678", "6222021202001234567", "天穹一号专班"] {
        assert!(!report.after_preview.contains(leak), "沙盘出境文本不可包含明文 {}", leak);
    }
    assert!(report.mappings.len() >= 5, "映射词典应完整列出每项真值⇄密文对照");

    // 2. 原生 GPU 图表规格自动推演（支持千分位逗号和人民币符号）
    let headers = vec!["所属街道".into(), "实发总额".into(), "备注".into()];
    let rows = vec![
        vec!["西湖街道".into(), "¥128,450.50".into(), "正常".into()],
        vec!["翠苑街道".into(), "¥96,200.00".into(), "正常".into()],
        vec!["古荡街道".into(), "¥74,880.25".into(), "复核".into()],
    ];
    let chart = infer_chart_spec_from_table("各街道实发汇总", &headers, &rows)
        .expect("多行分组聚合结果必须成功推演图表规格");
    assert_eq!(chart.x_label, "所属街道");
    assert_eq!(chart.y_label, "实发总额");
    assert_eq!(chart.points.len(), 3);
    assert!((chart.points[0].value - 128450.5).abs() < 1e-3);
    // 单行或纯文本表应优雅返回 None
    assert!(infer_chart_spec_from_table("单行", &headers, &rows[..1]).is_none());

    // 3. 全库密级雷达 + 人工改级 + AI 实时视界屏蔽表 + 真实涉密样本抽取 + v2 专业配置持久化
    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
    kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "测试")?;

    let radar_before = kernel.scan_asset_classification()?;
    assert!(!radar_before.is_empty(), "密级雷达必须扫描出示例库全部列");
    assert_eq!(
        radar_before[0].sensitivity,
        SensitivityLevel::Secret,
        "密级雷达必须按 涉密 → 敏感 → 公开 降序置顶"
    );
    assert!(
        !radar_before[0].reason_cn.is_empty(),
        "每列必须给出明确中文识别依据"
    );
    let sample_sentence = kernel.sample_secret_row_sentence();
    assert!(
        sample_sentence.is_some(),
        "示例库含涉密列，应能抽取真实涉密行供脱敏沙盘实测"
    );

    // 人工覆盖某公开列为涉密，验证雷达立即标记 is_user_override = true
    let target_col = radar_before
        .iter()
        .find(|c| c.sensitivity == SensitivityLevel::Public)
        .expect("示例库应有公开列")
        .clone();
    kernel.dispatch(
        WorkbenchAction::SetColumnSensitivity {
            table: target_col.table_ref.clone(),
            column: target_col.column_name.clone(),
            level: SensitivityLevel::Secret,
        },
        "用户",
    )?;
    let radar_after = kernel.scan_asset_classification()?;
    let overridden = radar_after
        .iter()
        .find(|c| c.table_ref == target_col.table_ref && c.column_name == target_col.column_name)
        .expect("改级列仍在雷达中");
    assert_eq!(overridden.sensitivity, SensitivityLevel::Secret);
    assert!(overridden.is_user_override);

    // AI 实时视界：验证 excluded_tables 精准过滤 & Token 预算实时变化
    let snap = kernel.snapshot()?;
    let all_focus = FocusContext::default();
    let lens_all = build_context_lens_snapshot(&snap, &all_focus);
    assert_eq!(lens_all.visible_tables.len(), snap.folio_cards.len());
    assert_eq!(lens_all.excluded_count, 0);
    assert!(lens_all.estimated_prompt_tokens > 0);
    assert!(estimate_cjk_tokens("分析各街道补贴发放异常情况") >= 6);

    let first_qual = snap.folio_cards[0].table_ref.qualified_sql();
    let filtered_focus = FocusContext {
        excluded_tables: vec![first_qual],
        ..Default::default()
    };
    let lens_filtered = build_context_lens_snapshot(&snap, &filtered_focus);
    assert_eq!(lens_filtered.visible_tables.len(), snap.folio_cards.len() - 1);
    assert_eq!(lens_filtered.excluded_count, 1);

    // 4. LlmConfig v2 向后兼容反序列化 + 完整保存回读
    let legacy_json = r#"{"provider":"DeepSeek","base_url":"https://api.deepseek.com/v1","model":"deepseek-chat"}"#;
    let parsed_legacy: LlmConfig = serde_json::from_str(legacy_json)?;
    assert_eq!(parsed_legacy.reasoning_effort, ReasoningEffort::Medium);
    assert_eq!(parsed_legacy.max_output_tokens, 4096);
    assert_eq!(parsed_legacy.tool_approval_mode, ToolApprovalMode::Standard);
    assert_eq!(parsed_legacy.assistant_style, AssistantStyle::Analyst);
    assert!(parsed_legacy.auto_ai_suggestions);

    let mut pro_cfg = snap.settings.llm_config.clone();
    pro_cfg.reasoning_effort = ReasoningEffort::High;
    pro_cfg.max_output_tokens = 16384;
    pro_cfg.tool_approval_mode = ToolApprovalMode::Strict;
    pro_cfg.assistant_style = AssistantStyle::Executive;
    pro_cfg.custom_system_prompt = "所有金额换算为万元".into();
    pro_cfg.auto_ai_suggestions = false;
    kernel.dispatch(
        WorkbenchAction::UpdateLlmConfig {
            config: pro_cfg,
            api_key: None,
        },
        "用户",
    )?;
    let snap2 = kernel.snapshot()?;
    assert_eq!(snap2.settings.llm_config.reasoning_effort, ReasoningEffort::High);
    assert_eq!(snap2.settings.llm_config.max_output_tokens, 16384);
    assert_eq!(snap2.settings.llm_config.tool_approval_mode, ToolApprovalMode::Strict);
    assert_eq!(snap2.settings.llm_config.assistant_style, AssistantStyle::Executive);
    assert_eq!(snap2.settings.llm_config.custom_system_prompt, "所有金额换算为万元");
    assert!(!snap2.settings.llm_config.auto_ai_suggestions);
    Ok(())
}

/// ============================================================================
/// 模块 F7：真实工具执行涉密表 -> Airlock 动态实体注册 -> 出境密文绝不与本地明文一致
/// ============================================================================
#[test]
fn module_f7_tool_secret_rows_register_and_mask_reversibly() -> Result<()> {
    use std::sync::Arc;
    use aurry_proto::{FocusContext, SensitivityLevel, WorkbenchAction};
    use parking_lot::Mutex;

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
    kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "测试")?;

    let radar = kernel.scan_asset_classification()?;
    let secret_table = radar
        .iter()
        .find(|c| c.sensitivity == SensitivityLevel::Secret)
        .expect("示例库应含涉密列")
        .table_ref
        .qualified_sql();

    let shared_kernel = Arc::new(Mutex::new(kernel));
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let sql = format!("SELECT * FROM {secret_table} LIMIT 5");
    let args_json = serde_json::json!({ "sql": sql }).to_string();

    let out = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &args_json,
        SecurityPosture::PublicAirlock,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );

    assert!(out.ok, "SQL 工具应执行成功: {}", out.llm_result_text);
    // 工具本地输出保留完整真值（不再提前破坏成不可逆星号）
    assert!(
        !out.llm_result_text.contains("****"),
        "本地阶段不应提前用不可逆星号破坏真值: {}",
        out.llm_result_text
    );

    // 经由 Airlock 出境加密后，明文与密文必须存在真实差异，且可 100% 逆向还原
    let mut stats = AirlockMaskStats::default();
    let masked = airlock.mask_outbound(&out.llm_result_text, &mut stats);
    assert!(
        stats.fpe_count + stats.entity_count > 0,
        "涉密表查询结果出境必须命中脱敏规则，当前统计: {:?}",
        stats
    );
    assert_ne!(
        out.llm_result_text, masked,
        "出境密文不得与本地明文完全一致"
    );
    assert_eq!(
        airlock.unmask_inbound(&masked),
        out.llm_result_text,
        "密文必须支持 100% 无损逆向还原"
    );
    Ok(())
}
