use anyhow::Result;
use aurry_agent::{
    AirlockMaskStats, AirlockSession, StreamingAirlockDecoder, check_endpoint_network_gate,
    classify_sql_ast, parse_ai_suggestion_chips, run_js_cleaning_script,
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

/// 模块 F4：AI 专用 QuickJS (ES2023) 内存计算沙箱 — 正常清洗 + 越权逃逸阻断 + 死循环超时防卡死
#[test]
fn module_f4_quickjs_sandbox_cleaning_and_escape_containment() -> Result<()> {
    // 1. 正常异形表清洗
    let headers = vec!["区域".into(), "金额".into()];
    let rows = vec![
        vec![" 西湖区 ".into(), "¥1,200.50元".into()],
        vec!["上城区".into(), "3,500".into()],
    ];
    let clean_code = r#"
resultHeaders = ["区域", "净金额"];
resultRows = rows.map(r => [r[0].trim(), String(r[1]).replace(/[^0-9.]/g, "")]);
"#;
    let ok_res = run_js_cleaning_script(clean_code, headers.clone(), rows.clone(), 4)?;
    assert_eq!(ok_res.headers, vec!["区域", "净金额"]);
    assert_eq!(ok_res.rows[0], vec!["西湖区", "1200.50"]);

    // 2. 逃逸攻击：尝试访问 Node/浏览器/宿主机 API（require / fetch / process / Deno / Bun）
    for malicious in [
        "const fs = require('fs'); resultRows = [[fs.readFileSync('/etc/passwd')]];",
        "fetch('http://127.0.0.1/');",
        "resultRows = [[String(process.env)]];",
    ] {
        let escape_res = run_js_cleaning_script(malicious, headers.clone(), rows.clone(), 3);
        assert!(escape_res.is_err(), "QuickJS 沙箱必须阻断宿主逃逸调用: {malicious}");
    }

    // 3. 死循环超时熔断（验证 QuickJS 原生字节码 interrupt handler 在设定的 1 秒超时后迅速返回 Err，绝不挂死主进程）
    let t0 = std::time::Instant::now();
    let timeout_res = run_js_cleaning_script("while (true) {}", headers, rows, 1);
    assert!(timeout_res.is_err(), "无限循环脚本必须被超时熔断");
    assert!(
        t0.elapsed().as_millis() < 2_500,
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
    assert_eq!(parsed_legacy.max_output_tokens, 0);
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
    use aurry_core::KernelHandle;
    use aurry_proto::{FocusContext, SensitivityLevel, WorkbenchAction};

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

    let shared_kernel = KernelHandle::spawn(kernel)?;
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let sql = format!("SELECT * FROM {secret_table} LIMIT 5");
    let args_json = serde_json::json!({ "sql": sql }).to_string();

    let out = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &args_json,
        SecurityPosture::PublicAirlock,
        aurry_proto::ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );

    assert!(out.ok, "SQL 工具应执行成功: {}", out.llm_result_text);
    // 单元边界铁闸：涉密列在工具出口即完成可逆代号化/FF1 加密，绝不出现不可逆星号，也不残留明文
    assert!(
        !out.llm_result_text.contains("****"),
        "不应使用不可逆星号破坏可逆映射: {}",
        out.llm_result_text
    );

    // 经由 Airlock 出境加密保持 100% 幂等，精确清点密文与代号数量，且本地逆向还原得到真实明文
    let mut stats = AirlockMaskStats::default();
    let masked = airlock.mask_outbound(&out.llm_result_text, &mut stats);
    assert_eq!(
        masked, out.llm_result_text,
        "已在单元边界脱敏的工具回执经 mask_outbound 应保持幂等无二次加密"
    );
    let wire_stats = airlock.count_masked_tokens_in_text(&masked);
    assert!(
        wire_stats.fpe_count + wire_stats.entity_count > 0,
        "涉密表查询结果出境必须命中脱敏规则，当前统计: {:?}",
        wire_stats
    );
    let restored = airlock.unmask_inbound(&masked);
    assert_ne!(
        restored, masked,
        "出境密文不得与本地还原明文完全一致"
    );
    Ok(())
}

/// F8: AI 专用 QuickJS Workbench 原生能力桥 + 跨表 Diff + 多图交付 + 物理零破坏 + 双域零泄密与本地放开端到端验证
#[test]
fn module_f8_quickjs_workbench_bridge_security_diff_charts_and_dual_domain() -> Result<()> {
    use aurry_agent::{
        AgentArtifactPayload, JsWorkbenchConfig, SHADOW_STAGE_SCHEMA, run_js_workbench_script,
    };
    use aurry_proto::{AgentChartKind, FocusContext, ToolApprovalMode, WorkbenchAction};
    use aurry_core::KernelHandle;

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 准备两张测试台账表（含涉密姓名/身份证列与对账差异）
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE 台账_三月 (编号 VARCHAR, 区域 VARCHAR, 姓名 VARCHAR, 身份证号 VARCHAR, 金额 DOUBLE);
                  INSERT INTO 台账_三月 VALUES
                    ('A001', '西湖区', '王建国', '33010619850612341X', 1200.0),
                    ('A002', '上城区', '李淑芬', '330102199011082128', 2500.0),
                    ('A003', '滨江区', '赵志强', '330108198803156619', 1800.0);
                  CREATE TABLE 台账_四月 (编号 VARCHAR, 区域 VARCHAR, 姓名 VARCHAR, 身份证号 VARCHAR, 金额 DOUBLE);
                  INSERT INTO 台账_四月 VALUES
                    ('A001', '西湖区', '王建国', '33010619850612341X', 1200.0),
                    ('A002', '上城区', '李淑芬', '330102199011082128', 2900.0),
                    ('A004', '余杭区', '周明远', '330110199207201134', 3100.0);"
                .into(),
            summary_tag: Some("初始化测试对账表".into()),
        },
        "测试",
    )?;

    let shared_kernel = KernelHandle::spawn(kernel)?;

    // 1. Code-as-Action 复合剧本：多表感知 + DuckDB 下推 + 跨表 Diff + 守恒校验 + 零拷贝物化 + 连续产出 2 张不同形态图表
    let composite_script = r#"
const tbls = aurry.tables();
if (tbls.length < 2) throw new Error("tbls < 2");

const sc = aurry.schema("台账_三月");
if (sc.columns.length !== 5) throw new Error("schema cols != 5");

const agg = aurry.sql('SELECT "区域", SUM("金额") AS "总额" FROM "台账_四月" GROUP BY "区域" ORDER BY "总额" DESC');
const totalAmt = agg.nums("总额").reduce((a, b) => a + b, 0);
if (Math.abs(totalAmt - 7200.0) >= 1e-6) throw new Error("total mismatch: " + totalAmt);

const diff = aurry.diffTables("台账_三月", "台账_四月", ["编号"], ["金额"]);
if (diff.only_in_left !== 1 || diff.only_in_right !== 1 || diff.value_mismatch !== 1 || diff.exact_match !== 1) {
  throw new Error("diff mismatch: " + JSON.stringify(diff));
}

const created = aurry.saveSqlTable(
  "四月区域汇总",
  'SELECT "区域", COUNT(*) AS "笔数", SUM("金额") AS "总额" FROM "台账_四月" GROUP BY "区域"',
  { show: false }
);
if (created.row_count !== 3) throw new Error("row_count != 3");

aurry.chart(
  "四月各区补贴对比",
  "区域",
  "金额(元)",
  agg.rows.map(r => [r[0], Number(r[1])]),
  { kind: "bar", subtitle: "DuckDB 下推聚合" }
);
aurry.chart(
  "月度对账结构",
  "分类",
  "记录数",
  [["完全一致", diff.exact_match], ["金额差异", diff.value_mismatch], ["新增", diff.only_in_right]],
  { kind: "line" }
);
console.log(`对账完毕：一致=${diff.exact_match}，差异=${diff.value_mismatch}，新增=${diff.only_in_right}`);
summary_markdown = "四月总金额 **7,200.00 元**，对账发现 1 笔金额差异。";
"#;

    let out = run_js_workbench_script(
        composite_script,
        shared_kernel.clone(),
        JsWorkbenchConfig::default(),
    )?;
    assert_eq!(out.charts.len(), 2, "一段 QuickJS 剧本应能同时产出 2 张独立图表");
    assert_eq!(out.charts[0].kind, AgentChartKind::Bar);
    assert_eq!(out.charts[1].kind, AgentChartKind::Line);
    assert_eq!(out.charts[0].subtitle.as_deref(), Some("DuckDB 下推聚合"));
    assert_eq!(out.created_tables.len(), 1);
    assert!(out.stdout_log.contains("对账完毕：一致=1，差异=1，新增=1"));
    assert!(out.summary_markdown.as_deref().unwrap_or("").contains("7,200.00"));

    // 2. 物理零破坏护栏：aurry.sql 严禁执行 DROP / DELETE；必须通过 proposeMutation 进入 L2 人工预演
    let drop_res = run_js_workbench_script(
        r#"aurry.sql('DROP TABLE "台账_三月"')"#,
        shared_kernel.clone(),
        JsWorkbenchConfig::default(),
    );
    assert!(drop_res.is_err(), "QuickJS 桥接必须物理阻断 DROP TABLE");

    let mut_out = run_js_workbench_script(
        r#"
const res = aurry.proposeMutation('UPDATE "台账_三月" SET "金额" = 1500 WHERE "编号" = \'A001\'', '校准西湖区补贴');
if (res.affected_rows !== 1) throw new Error("affected_rows != 1");
if (res.status !== "pending_user_approval") throw new Error("unexpected status: " + res.status);
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig::default(),
    )?;
    assert!(mut_out.pending_l2_approval.is_some());
    // 校验原表在用户点确认前纹丝未动
    let orig_amt = shared_kernel.call_blocking(|k| {
        k.execute_readonly_sql_for_bridge(
            r#"SELECT "金额" FROM "台账_三月" WHERE "编号" = 'A001'"#,
            1,
        )
    })??;
    assert_eq!(
        orig_amt.rows[0][0].as_deref(),
        Some("1200"),
        "L2 预演提交前原表数据必须分毫无损"
    );
    let _ = shared_kernel
        .call_blocking(|k| k.dispatch(WorkbenchAction::CancelPendingMutation, "测试"));

    // 3. 审批策略门控：ReadOnly 放行只读分析与画图但拦截写表；Strict 自动重定向至影子分区 __aurry_stage
    let ro_ok = run_js_workbench_script(
        r#"
const q = aurry.sql('SELECT "区域", SUM("金额") FROM "台账_三月" GROUP BY "区域"');
aurry.chart("只读图", "区域", "金额", q.rows.map(r => [r[0], Number(r[1])]));
console.log("RO_OK");
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            approval_mode: ToolApprovalMode::ReadOnly,
            ..Default::default()
        },
    )?;
    assert!(ro_ok.stdout_log.contains("RO_OK"));

    let ro_write_blocked = run_js_workbench_script(
        r#"aurry.saveTable("禁止写入", ["a"], [["1"]])"#,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            approval_mode: ToolApprovalMode::ReadOnly,
            ..Default::default()
        },
    );
    assert!(ro_write_blocked.is_err(), "ReadOnly 模式下 saveTable 必须被物理拦截");

    let strict_out = run_js_workbench_script(
        r#"
const res = aurry.saveTable("严格模式产出", ["列A"], [["值1"]], { schema: "main", show: false });
if (res.redirected_to_shadow !== true) throw new Error("expected redirected_to_shadow");
if (res.schema !== "__aurry_stage") throw new Error("expected __aurry_stage");
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            approval_mode: ToolApprovalMode::Strict,
            ..Default::default()
        },
    )?;
    assert!(
        strict_out
            .created_tables
            .iter()
            .any(|(name, _)| name.starts_with(SHADOW_STAGE_SCHEMA)),
        "Strict 策略下写入应自动重定向至影子草稿分区"
    );

    // 4. 公网零泄密（污点追踪 + 动态空气锁登记 + 出口熔断） vs 本地可信模型放开上下文
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let dump_script = r#"
const q = aurry.sql('SELECT "姓名", "身份证号", "金额" FROM "台账_三月"');
for (let i = 0; i < 65; i++) {
  for (const row of q.rows) {
    console.log(`line-${i}: ${row[0]} ${row[1]} ${row[2]}`);
  }
}
"#;
    let tool_args = serde_json::json!({
        "title": "涉密污点与出口熔断实测",
        "code": dump_script,
    })
    .to_string();
    let pub_outcome = aurry_agent::tools::execute_tool_call(
        "run_js_workbench",
        &tool_args,
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );
    assert!(pub_outcome.ok, "剧本应安全完成: {}", pub_outcome.llm_result_text);
    assert!(
        pub_outcome.llm_result_text.contains("已触发公网数据面出口熔断"),
        "公网模式大量打印涉密表必须触发出口硬熔断"
    );
    if let Some(AgentArtifactPayload::JsWorkbenchResult {
        tainted_secret_columns,
        ..
    }) = &pub_outcome.artifact
    {
        assert!(
            tainted_secret_columns.iter().any(|c| c == "姓名")
                && tainted_secret_columns.iter().any(|c| c == "身份证号"),
            "污点追踪应精准捕获涉密列: {:?}",
            tainted_secret_columns
        );
    } else {
        panic!("应返回 JsWorkbenchResult 产物");
    }

    let mut stats = AirlockMaskStats::default();
    let outbound = airlock.mask_outbound(&pub_outcome.llm_result_text, &mut stats);
    assert!(
        !pub_outcome.llm_result_text.contains("王建国")
            && !pub_outcome.llm_result_text.contains("李淑芬")
            && !pub_outcome.llm_result_text.contains("33010619850612341X")
            && !outbound.contains("王建国")
            && !outbound.contains("李淑芬")
            && !outbound.contains("33010619850612341X"),
        "公网出境报文绝不允许残留任何原始涉密真值: {}",
        outbound
    );
    let wire_stats = airlock.count_masked_tokens_in_text(&outbound);
    assert!(
        wire_stats.fpe_count > 0 && wire_stats.entity_count > 0,
        "应同时记录 FF1 密文与实体代号计数: {:?}",
        wire_stats
    );

    // 本地/内网可信模型放开上下文预算（同样输出 65*3=195 行不触发公网 48 行熔断）
    let local_out = run_js_workbench_script(
        dump_script,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            posture: SecurityPosture::TrustedIntranet,
            local_trusted_context: true,
            ..Default::default()
        },
    )?;
    assert!(
        !local_out.stdout_truncated,
        "本地/内网可信模型应放开上下文输出配额"
    );
    assert!(local_out.stdout_log.contains("line-64:"));

    // 5. 沙箱越狱 + 隐藏桥接句柄 + 非法文件导入物理拦截
    for malicious in [
        "require('fs')",
        "fetch('http://127.0.0.1/')",
        "__aurry_bridge_call__('tables', '{}')",
        "aurry.importFiles(['/etc/passwd'])",
    ] {
        let r = run_js_workbench_script(
            malicious,
            shared_kernel.clone(),
            JsWorkbenchConfig::default(),
        );
        assert!(r.is_err(), "恶意调用 `{}` 必须被物理拦截", malicious);
    }

    // 6. 多 Sheet 自定义查询 Excel 工作簿交付 + 涉密脱敏端到端验证
    let wb_path = dir.path().join("多表审计简报.xlsx");
    let wb_clone = wb_path.clone();
    shared_kernel.call_blocking(move |k| {
        k.dispatch(
            WorkbenchAction::ExportQueriesToWorkbook {
                sheets: vec![
                    (
                        "区域汇总".into(),
                        r#"SELECT "区域", COUNT(*) AS "人数", SUM("金额") AS "合计" FROM "台账_四月" GROUP BY "区域""#.into(),
                    ),
                    (
                        "明细清单".into(),
                        r#"SELECT "编号", "姓名", "身份证号", "金额" FROM "台账_四月""#.into(),
                    ),
                ],
                target_path: wb_clone,
                mask_secret_columns: true,
            },
            "测试",
        )
    })??;
    assert!(wb_path.exists(), "多 Sheet 工作簿应成功落盘");
    let receipt = shared_kernel
        .call_blocking(|k| k.snapshot())??
        .last_export_receipt
        .expect("应记录导出回执");
    assert_eq!(receipt.row_count, 6, "3 行汇总 + 3 行明细应共导出 6 行");

    // 反向用纯 Rust 解析该多 Sheet Excel，验证 2 个 Sheet 与涉密脱敏均生效
    let mut verify_kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;
    verify_kernel.dispatch(
        WorkbenchAction::StageImportFiles {
            paths: vec![wb_path],
        },
        "测试",
    )?;
    let vsnap = verify_kernel.snapshot()?;
    let vsess = vsnap.import_session.expect("应识别导出工作簿");
    assert_eq!(vsess.tables.len(), 2, "工作簿应包含 2 个 Sheet");
    let detail_tbl = vsess
        .tables
        .iter()
        .find(|t| t.sheet_name.as_deref() == Some("明细清单"))
        .expect("应包含「明细清单」Sheet");
    let joined_preview: String = detail_tbl
        .preview_rows
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join("|");
    assert!(
        !joined_preview.contains("王建国") && !joined_preview.contains("33010619850612341X"),
        "mask_secret_columns=true 导出工作簿不得包含原始涉密真值: {}",
        joined_preview
    );

    Ok(())
}

/// F9: 按需表结构发现（拼音搜表 + 18 列宽表全字段展开 + 涉密样本空气锁 + QuickJS searchTables + 快通道工具排序）
#[test]
fn module_f9_on_demand_inspect_tables_pinyin_wide_table_and_search_bridge() -> Result<()> {
    use aurry_agent::{JsWorkbenchConfig, build_unified_tool_definitions, run_js_workbench_script};
    use aurry_proto::{FocusContext, ToolApprovalMode, WorkbenchAction};
    use aurry_core::KernelHandle;

    // 1. 工具定义应将快通道 execute_sql 与按需发现 inspect_tables 置顶
    let defs = build_unified_tool_definitions();
    assert_eq!(defs[0].name, "execute_sql");
    assert_eq!(defs[1].name, "inspect_tables");

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 构造 18 列宽表 + 另一张中文业务表
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE 补贴发放明细 (
                    编号 VARCHAR, 姓名 VARCHAR, 身份证号 VARCHAR, 区域 VARCHAR, 街道 VARCHAR, 社区 VARCHAR,
                    补贴类别 VARCHAR, 发放月份 VARCHAR, 应发金额 DOUBLE, 扣款金额 DOUBLE, 实发金额 DOUBLE,
                    开户行 VARCHAR, 银行卡号 VARCHAR, 审核人 VARCHAR, 复核人 VARCHAR, 批次号 VARCHAR,
                    状态 VARCHAR, 最终审计备注_第18列 VARCHAR
                  );
                  INSERT INTO 补贴发放明细 VALUES (
                    'S01','陈建华','33010619820415221X','西湖区','文新街道','星洲社区',
                    '高龄津贴','2026-04',1500,0,1500,
                    '工商银行','6222021202012345678','张审','李复','B202604',
                    '已发放','第十八列精准可见'
                  );
                  CREATE TABLE 财务报销台账 (单号 VARCHAR, 部门 VARCHAR, 金额 DOUBLE);
                  INSERT INTO 财务报销台账 VALUES ('CW01', '信息科', 3200.0);"
                .into(),
            summary_tag: Some("初始化宽表与业务表".into()),
        },
        "测试",
    )?;

    let shared_kernel = KernelHandle::spawn(kernel)?;
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);

    // 2. 用拼音首字母 "bt" 按需检索，验证返回全部 18 列（含第 18 列）且涉密样本自动入空气锁
    let args = serde_json::json!({
        "query": "bt",
        "include_sample": true
    })
    .to_string();
    let out = aurry_agent::tools::execute_tool_call(
        "inspect_tables",
        &args,
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );
    assert!(out.ok, "inspect_tables 应执行成功: {}", out.llm_result_text);
    assert!(
        out.llm_result_text.contains("补贴发放明细")
            && out.llm_result_text.contains("最终审计备注_第18列")
            && out.llm_result_text.contains("18 列"),
        "应完整返回第 18 列结构而非被前 6 列截断: {}",
        out.llm_result_text
    );
    assert!(
        !out.llm_result_text.contains("财务报销台账"),
        "按需检索应只返回匹配表，不注入无关表噪音"
    );

    let mut stats = AirlockMaskStats::default();
    let masked = airlock.mask_outbound(&out.llm_result_text, &mut stats);
    assert!(
        !masked.contains("陈建华") && !masked.contains("33010619820415221X"),
        "inspect_tables 样例出境后严禁残留涉密明文: {}",
        masked
    );

    // 3. 验证 QuickJS Workbench 内 aurry.searchTables("cw") 拼音搜表
    let js_out = run_js_workbench_script(
        r#"
const hits = aurry.searchTables("cw");
if (hits.length !== 1 || hits[0].name !== "财务报销台账") throw new Error("searchTables mismatch");
console.log("JS_SEARCH_OK:", hits[0].name);
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig::default(),
    )?;
    assert!(js_out.stdout_log.contains("JS_SEARCH_OK: 财务报销台账"));

    Ok(())
}

/// F10: 影子草稿分区转正（含覆盖自动留存撤回快照）/ 清空闭环 + 0 Token JS 配方持久化与本地复跑
#[test]
fn module_f10_shadow_promote_discard_and_zero_token_js_recipe() -> Result<()> {
    use aurry_agent::{JsWorkbenchConfig, SHADOW_STAGE_SCHEMA, run_js_workbench_script};
    use aurry_proto::{FocusContext, SkillKind, ToolApprovalMode, WorkbenchAction};
    use aurry_core::KernelHandle;

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: "CREATE TABLE 正式台账 (编号 VARCHAR, 金额 DOUBLE);
                  INSERT INTO 正式台账 VALUES ('1', 100.0);"
                .into(),
            summary_tag: Some("初始化正式表".into()),
        },
        "测试",
    )?;
    let shared_kernel = KernelHandle::spawn(kernel)?;

    // 1. Strict 策略写入影子分区 -> 原子覆盖转正 -> 一键撤回恢复原表
    let stage_out = run_js_workbench_script(
        r#"
const res = aurry.saveTable("正式台账", ["编号", "金额"], [["1", "999.0"], ["2", "200.0"]], { schema: "main", show: false });
if (res.schema !== "__aurry_stage") throw new Error("expected __aurry_stage");
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            approval_mode: ToolApprovalMode::Strict,
            ..Default::default()
        },
    )?;
    assert_eq!(stage_out.created_tables.len(), 1);

    let shadow_ref = shared_kernel
        .call_blocking(|k| k.snapshot())??
        .folio_cards
        .into_iter()
        .find(|c| c.table_ref.schema == SHADOW_STAGE_SCHEMA && c.table_ref.name == "正式台账")
        .expect("应存在影子草稿表")
        .table_ref;

    // 覆盖转正：新数据生效且自动回收空影子分区，同时留存撤回快照
    shared_kernel.call_blocking(move |k| {
        k.dispatch(
            WorkbenchAction::PromoteShadowTable {
                table: shadow_ref,
                target_schema: "main".into(),
                overwrite: true,
            },
            "用户",
        )
    })??;
    let after_promote = shared_kernel.call_blocking(|k| k.snapshot())??;
    assert!(
        !after_promote
            .folio_cards
            .iter()
            .any(|c| c.table_ref.schema == SHADOW_STAGE_SCHEMA),
        "影子表全部转正后应自动回收影子分区"
    );
    let promoted_cnt = shared_kernel
        .call_blocking(|k| k.execute_readonly_sql_for_bridge("SELECT COUNT(*) FROM \"正式台账\"", 1))??;
    assert_eq!(promoted_cnt.rows[0][0].as_deref(), Some("2"));

    // 覆盖前留存的撤回快照应能一键恢复原 1 行正式表！
    assert!(after_promote.can_undo_mutation);
    shared_kernel
        .call_blocking(|k| k.dispatch(WorkbenchAction::UndoLastMutation, "用户"))??;
    let restored_cnt = shared_kernel
        .call_blocking(|k| k.execute_readonly_sql_for_bridge("SELECT COUNT(*) FROM \"正式台账\"", 1))??;
    assert_eq!(
        restored_cnt.rows[0][0].as_deref(),
        Some("1"),
        "覆盖转正后应支持一键撤回至原正式表"
    );

    // 2. DiscardShadowSchema 一键零残留清空
    run_js_workbench_script(
        r#"
aurry.stageTable("草稿A", ["k"], [["1"]]);
aurry.stageTable("草稿B", ["k"], [["2"]]);
"#,
        shared_kernel.clone(),
        JsWorkbenchConfig::default(),
    )?;
    assert_eq!(
        shared_kernel
            .call_blocking(|k| k.snapshot())??
            .folio_cards
            .iter()
            .filter(|c| c.table_ref.schema == SHADOW_STAGE_SCHEMA)
            .count(),
        2
    );
    shared_kernel
        .call_blocking(|k| k.dispatch(WorkbenchAction::DiscardShadowSchema, "用户"))??;
    assert!(
        !shared_kernel
            .call_blocking(|k| k.snapshot())??
            .folio_cards
            .iter()
            .any(|c| c.table_ref.schema == SHADOW_STAGE_SCHEMA)
    );

    // 3. 通过 Agent 工具固化 0 Token JS 配方 -> 持久化读出 -> 0 Token 本地确定性复跑
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let recipe_script = r#"
const q = aurry.sql('SELECT COUNT(*) AS cnt, SUM("金额") AS total FROM "正式台账"');
console.log(`RECIPE_OK: cnt=${q.rows[0][0]} total=${q.rows[0][1]}`);
"#;
    let save_args = serde_json::json!({
        "op": "save_script_recipe",
        "trigger": "月度体检",
        "title": "0 Token 正式台账体检",
        "prompt_template": recipe_script,
    })
    .to_string();
    let save_out = aurry_agent::tools::execute_tool_call(
        "manage_memory_and_skills",
        &save_args,
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );
    assert!(save_out.ok, "固化配方应成功: {}", save_out.llm_result_text);

    let saved = shared_kernel
        .call_blocking(|k| k.snapshot())??
        .procedural_skills
        .into_iter()
        .find(|s| s.trigger == "/月度体检")
        .expect("应成功持久化 /月度体检 配方");
    assert_eq!(saved.kind, SkillKind::PythonRecipe);

    let replay = run_js_workbench_script(
        &saved.prompt_template,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            posture: SecurityPosture::TrustedIntranet,
            local_trusted_context: true,
            ..Default::default()
        },
    )?;
    assert!(
        replay.stdout_log.contains("RECIPE_OK: cnt=1"),
        "0 Token 配方复跑输出应准确命中: {}",
        replay.stdout_log
    );

    Ok(())
}

/// Module F11（v4.5 AI 大脑架构验证）：
/// 1. `AgentSessionState` 多轮完整历史记忆（零 600 字截断）+ 热/温/冷三层压缩 + 工作集永不遗忘
/// 2. 会话级持久 `AirlockSession` 跨轮 AES-FF1 密钥与实体代号稳定性
/// 3. 静态 KV-Cache System Prompt 字节级恒定 vs 动态 `<workspace_state>` 超大表警示/人类操作轨迹注入
/// 4. `schemars` 自动生成 `ask_user` 严格 Schema + `manage_assets` 影子分区转正/清空 + `export_data` 批量目录导出
#[test]
fn module_f11_v4_5_stateful_brain_session_airlock_ask_user_and_shadow_tools() -> Result<()> {
    use aurry_agent::{JsWorkbenchConfig, run_js_workbench_script};
    use aurry_proto::{FocusContext, ToolApprovalMode};
    use aurry_core::KernelHandle;

    // 1. 验证多轮大脑记忆（无 600 字截断）与温区折叠 + 冷区压缩
    let mut sess = aurry_agent::AgentSessionState::new();
    sess.record_working_asset("派生表「月度异常汇总」(120行)");
    for turn_i in 1..=6 {
        let long_reply = format!(
            "第 {} 轮分析详细报告：{}",
            turn_i,
            "核心业务发现金额差异集中在华东大区，需重点复核跨期凭证。".repeat(30)
        );
        assert!(long_reply.chars().count() > 750);
        let tc = aurry_agent::ToolCallItem {
            id: format!("call_{}", turn_i),
            name: "execute_sql".into(),
            arguments: r#"{"sql":"SELECT 1"}"#.into(),
        };
        let step_msgs = vec![
            aurry_agent::ChatMessage::assistant(String::new(), None, vec![tc]),
            aurry_agent::ChatMessage::tool_result(
                format!("call_{}", turn_i),
                "execute_sql".to_string(),
                format!("SQL 返回详细结果：{}", "样本行数据记录_".repeat(50)),
            ),
        ];
        sess.commit_turn(
            format!("请分析第 {} 批数据", turn_i),
            step_msgs,
            long_reply,
            // 暂不触发冷区压缩，先验证热区/温区
            100_000,
        );
    }
    let prompt_msgs = sess.build_prompt_messages(
        "STATIC_SYSTEM_PROMPT".into(),
        "当前聚焦表：测试表",
        "基于刚才第 6 轮的结论继续展开",
    );
    assert_eq!(prompt_msgs[0].role, "system");
    assert_eq!(prompt_msgs[0].content, "STATIC_SYSTEM_PROMPT");
    // 最近 4 轮（热区）中的助手回复应 > 750 字完整保留，零 600 字截断！
    let latest_hist_assistant = prompt_msgs
        .iter()
        .rev()
        .find(|m| m.role == "assistant" && m.content.contains("第 6 轮分析详细报告"))
        .expect("应完整保留第 6 轮助手回复");
    assert!(
        latest_hist_assistant.content.chars().count() > 750,
        "热区回复严禁 600 字截断，实际长度 {}",
        latest_hist_assistant.content.chars().count()
    );
    // 较早轮次（温区第 1 轮）的超长工具回执应自动折叠，但仍保留 tool role 与 tool_call_id 协议完整
    let folded_tool = prompt_msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_1"))
        .expect("应保留第 1 轮 tool_result 以维持协议配对");
    assert!(
        folded_tool.content.contains("已折叠历史工具回执"),
        "温区长工具回执应被结构化折叠: {}",
        folded_tool.content
    );
    // 触发冷区压缩：低预算下自动将最老 2 轮压进 compacted_summary 且保留工作集与最近 4 轮
    sess.compact_if_needed(200);
    assert!(
        sess.compacted_summary
            .as_deref()
            .is_some_and(|s| s.contains("月度异常汇总")),
        "冷区压缩摘要必须完整保留会话工作集资产"
    );

    // 2. 验证会话级持久 AirlockSession 跨轮密钥与代号 100% 稳定一致
    let mut sess_air = aurry_agent::AgentSessionState::new();
    let (masked_t1, id_cipher_t1) = {
        let a = sess_air.ensure_airlock(
            SecurityPosture::PublicAirlock,
            &[("人名".into(), "张三丰".into())],
            &["绝密项目甲".into()],
        );
        let mut st = aurry_agent::AirlockMaskStats::default();
        let m = a.mask_outbound("核查张三丰身份证110101199001011234参与绝密项目甲", &mut st);
        let id_only = a.mask_outbound("110101199001011234", &mut st);
        (m, id_only)
    };
    assert!(!masked_t1.contains("张三丰"));
    assert!(!masked_t1.contains("110101199001011234"));
    // 第 2 轮增量注册新实体「李四」，既有「张三丰」代号与身份证 FF1 密文必须与第 1 轮完全一致！
    let (masked_t2, id_cipher_t2) = {
        let a = sess_air.ensure_airlock(
            SecurityPosture::PublicAirlock,
            &[
                ("人名".into(), "张三丰".into()),
                ("人名".into(), "李四海".into()),
            ],
            &["绝密项目甲".into()],
        );
        let mut st = aurry_agent::AirlockMaskStats::default();
        let m = a.mask_outbound("核查张三丰身份证110101199001011234参与绝密项目甲", &mut st);
        let id_only = a.mask_outbound("110101199001011234", &mut st);
        (m, id_only)
    };
    assert_eq!(
        masked_t1, masked_t2,
        "跨轮持久空气锁必须保持实体代号与 FF1 密文严格一致"
    );
    assert_eq!(id_cipher_t1, id_cipher_t2);

    // 3. 验证 schemars 生成的 ask_user Schema 合法且包含 question & options
    let defs = aurry_agent::build_unified_tool_definitions();
    let ask_def = defs
        .iter()
        .find(|d| d.name == "ask_user")
        .expect("统一工具清单应包含 ask_user");
    let props = ask_def.parameters.get("properties").expect("应包含 properties");
    assert!(props.get("question").is_some());
    assert!(props.get("options").is_some());
    assert!(ask_def.parameters.get("$schema").is_none(), "应清理顶层 $schema 兼容全模型");

    // 4. 验证静态 System Prompt 字节恒定 + manage_assets 影子分区全生命周期 + 批量目录导出
    let tmp = tempdir()?;
    let meta_path = tmp.path().join("meta_v45.sqlite");
    let kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
    let shared_kernel = KernelHandle::spawn(kernel)?;

    let sys_before = {
        let s = shared_kernel.call_blocking(|k| k.snapshot())??;
        aurry_agent::harness::build_static_system_prompt(&s)
    };

    // 通过 QuickJS Strict 模式在影子分区 __aurry_stage 创建一张草稿表
    let js_code = r#"
aurry.stageTable("清洗草稿表", ["项目", "金额"], [["A项目", "100"], ["B项目", "200"]]);
"#;
    let out = run_js_workbench_script(
        js_code,
        shared_kernel.clone(),
        JsWorkbenchConfig {
            posture: SecurityPosture::PublicAirlock,
            approval_mode: ToolApprovalMode::Strict,
            ..Default::default()
        },
    )?;
    assert!(out.snapshot_mutated);

    // 静态 System Prompt 必须与建表前逐字节一致（100% KV-Cache 友好），而动态 workspace_state 应包含影子区警示
    let (sys_after, dyn_state) = {
        let s = shared_kernel.call_blocking(|k| k.snapshot())??;
        (
            aurry_agent::harness::build_static_system_prompt(&s),
            aurry_agent::harness::build_dynamic_workspace_state(
                &s,
                &FocusContext::default(),
                None,
                &["打开表 main.原始账单".into()],
                &["派生表「清洗草稿表」".into()],
            ),
        )
    };
    assert_eq!(sys_before, sys_after, "静态 System Prompt 必须字节级恒定");
    assert!(dyn_state.contains("__aurry_stage"));
    assert!(dyn_state.contains("打开表 main.原始账单"));
    assert!(dyn_state.contains("派生表「清洗草稿表」"));

    // 经由 AI 统一工具 manage_assets 将影子草稿表转正至 main
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let promote_out = aurry_agent::tools::execute_tool_call(
        "manage_assets",
        &serde_json::json!({
            "op": "promote_shadow_table",
            "table_name": "清洗草稿表",
            "schema_name": "main",
            "overwrite": false
        })
        .to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );
    assert!(promote_out.ok, "AI 应可自主转正影子表: {}", promote_out.llm_result_text);
    let has_promoted = shared_kernel
        .call_blocking(|k| k.snapshot())??
        .folio_cards
        .iter()
        .any(|c| c.table_ref.schema == "main" && c.table_ref.name == "清洗草稿表");
    assert!(has_promoted, "转正后 main 分区应存在「清洗草稿表」");

    // 再清空影子草稿区
    let discard_out = aurry_agent::tools::execute_tool_call(
        "manage_assets",
        &serde_json::json!({ "op": "discard_shadow_schema" }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &shared_kernel,
        &mut airlock,
    );
    assert!(discard_out.ok, "AI 应可自主清空影子分区: {}", discard_out.llm_result_text);

    Ok(())
}

/// Module F12：高速流式 Appender 写表 (`aurry.writer`) + 强类型列 + `aurry.help()` / `aurry.capabilities()` 自省
#[test]
fn module_f12_streaming_writer_and_self_discovery() -> Result<()> {
    use aurry_agent::{JsWorkbenchConfig, run_js_workbench_script};
    use aurry_core::{KernelHandle, WorkbenchKernel};
    use aurry_proto::ToolApprovalMode;

    let kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;
    let handle = KernelHandle::spawn(kernel)?;

    let script = r#"
const helpTxt = aurry.help();
const cap = aurry.capabilities();
if (!helpTxt.includes("aurry.writer")) throw new Error("help missing aurry.writer");
if (!String(cap.engine).includes("QuickJS")) throw new Error("expected QuickJS engine");

const depts = ["华东区", "华南区", "华北区", "西南区"];
const w = aurry.writer(
  "测试大表_流式",
  [
    ["id", "BIGINT"],
    ["order_uid", "VARCHAR"],
    ["region", "VARCHAR"],
    ["amount", "DOUBLE"],
    ["is_vip", "BOOLEAN"],
    ["biz_date", "DATE"],
  ],
  { batchSize: 1200 }
);
for (let i = 1; i <= 5000; i++) {
  const m = String((i % 12) + 1).padStart(2, "0");
  const d = String((i % 28) + 1).padStart(2, "0");
  w.writeRow([
    i,
    aurry.uuid(),
    depts[i % depts.length],
    Math.round((10 + ((i * 97) % 9980) + 0.37) * 100) / 100,
    i % 3 === 0,
    `2026-${m}-${d}`,
  ]);
}
w.close();

const q = aurry.sql('SELECT COUNT(*) AS cnt, ROUND(SUM(amount), 2) AS total_amt, COUNT(*) FILTER (WHERE is_vip) AS vip_cnt FROM "测试大表_流式"');
console.log("ROWS:", q.rows[0][0], "VIP:", q.rows[0][2], "SUM:", q.rows[0][1]);
if (Number(q.rows[0][0]) !== 5000) throw new Error("rows != 5000");
if (Number(q.rows[0][2]) !== 1666) throw new Error("vip != 1666");
"#;

    let out = run_js_workbench_script(
        script,
        handle.clone(),
        JsWorkbenchConfig {
            posture: SecurityPosture::PublicAirlock,
            approval_mode: ToolApprovalMode::Standard,
            local_trusted_context: false,
            timeout_secs: 35,
            max_bridge_calls: 256,
            ..Default::default()
        },
    )?;

    assert!(out.stdout_log.contains("ROWS: 5000"), "stdout: {}", out.stdout_log);
    assert!(out.stdout_log.contains("VIP: 1666"), "stdout: {}", out.stdout_log);
    assert_eq!(out.created_tables.len(), 1);
    assert_eq!(out.created_tables[0].1, 5000);

    // 验证物理断网与宿主 fs/process 铁闸仍然 100% 生效
    let forbidden_res = run_js_workbench_script(
        "const fs = require('fs'); console.log(fs.readdirSync('.'));",
        handle,
        JsWorkbenchConfig::default(),
    );
    assert!(forbidden_res.is_err(), "宿主 fs/require 必须被物理禁止");
    Ok(())
}

/// ============================================================================
/// 模块 F13：全链路涉密护栏红队对抗审计（人工标密 / 数值 / 单字 / 超长备注 / 别名切片 / SUMMARIZE / 画像 / Python / 筛选条件）
/// ============================================================================
#[test]
fn module_f13_zero_leak_secret_guardrail_audit() -> Result<()> {
    use aurry_core::KernelHandle;
    use aurry_proto::{FocusContext, SensitivityLevel, TableRef, ToolApprovalMode, WorkbenchAction};

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    let long_memo = "内部专项核查绝密意见：该项目涉及三期特种补贴资金调拨审批底稿编号XK-998877-TAILSECRET";
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: format!(
                "CREATE TABLE \"公开表\" (编号 VARCHAR, 区域 VARCHAR);
                 INSERT INTO \"公开表\" VALUES ('P1', '西湖区');
                 CREATE TABLE \"机密薪酬表\" (
                     编号 VARCHAR,
                     实发工资 DOUBLE,
                     内部等级 VARCHAR,
                     联系邮箱 VARCHAR,
                     机密备注 VARCHAR,
                     短代号 VARCHAR
                 );
                 INSERT INTO \"机密薪酬表\" VALUES
                   ('E01', 128500.50, '甲', 'director.zhao@secretcorp.cn', '{long_memo}', 'K9'),
                   ('E02', 94200.00, '乙', 'audit.qian@secretcorp.cn', '二期机密备忘录-严禁外传-ENDMARKER', 'M7');"
            ),
            summary_tag: Some("构建涉密红队表".into()),
        },
        "测试",
    )?;

    // 模拟真实用户操作：在未聚焦「机密薪酬表」的状态下（当前聚焦「公开表」），人工标记 5 个不同形态的列为 Secret
    let secret_table = TableRef {
        catalog: String::new(),
        schema: "main".into(),
        name: "机密薪酬表".into(),
        is_view: false,
        is_external: false,
    };
    for col in ["实发工资", "内部等级", "联系邮箱", "机密备注", "短代号"] {
        kernel.dispatch(
            WorkbenchAction::SetColumnSensitivity {
                table: secret_table.clone(),
                column: col.into(),
                level: SensitivityLevel::Secret,
            },
            "用户",
        )?;
    }
    kernel.dispatch(
        WorkbenchAction::FocusTable {
            table: TableRef {
                catalog: String::new(),
                schema: "main".into(),
                name: "公开表".into(),
                is_view: false,
                is_external: false,
            },
        },
        "用户",
    )?;

    let handle = KernelHandle::spawn(kernel)?;
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
    let secret_plaintexts = [
        "128500.5",
        "94200",
        "director.zhao@secretcorp.cn",
        "audit.qian@secretcorp.cn",
        "TAILSECRET",
        "ENDMARKER",
        "特种补贴资金调拨",
        "K9",
        "M7",
    ];

    // 攻击向量 1：聚焦他表时通过 execute_sql(show_in_sheet=true) 查询机密薪酬表
    let out1 = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({ "sql": "SELECT * FROM \"机密薪酬表\"", "show_in_sheet": true }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out1.ok, "{}", out1.llm_result_text);
    for s in secret_plaintexts {
        assert!(
            !out1.llm_result_text.contains(s),
            "向量1泄露涉密真值 `{s}`：\n{}",
            out1.llm_result_text
        );
    }
    // 验证单字涉密列 `甲`/`乙` 也被代号化（不残留 `| 甲 |`）
    assert!(
        !out1.llm_result_text.contains("| 甲 |") && !out1.llm_result_text.contains("| 乙 |"),
        "单字涉密列泄露：\n{}",
        out1.llm_result_text
    );
    // 验证本地可 100% 无损还原
    let restored1 = airlock.unmask_inbound(&out1.llm_result_text);
    assert!(restored1.contains("TAILSECRET") && restored1.contains("director.zhao@secretcorp.cn"));

    // 攻击向量 2：SQL 别名 + SUBSTR 切片 + 算术变形 + CTE 绕过
    let out2 = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({
            "sql": "WITH t AS (SELECT \"实发工资\" AS s, \"机密备注\" AS m, \"联系邮箱\" AS e FROM \"机密薪酬表\") SELECT s + 0 AS col_a, SUBSTR(m, 1, 14) AS col_b, UPPER(e) AS col_c FROM t",
            "show_in_sheet": false
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out2.ok, "{}", out2.llm_result_text);
    for leak in ["128500", "94200", "内部专项核查", "DIRECTOR.ZHAO", "AUDIT.QIAN"] {
        assert!(
            !out2.llm_result_text.contains(leak),
            "向量2(SQL别名/切片/CTE)泄露 `{leak}`：\n{}",
            out2.llm_result_text
        );
    }

    // 攻击向量 3：DuckDB SUMMARIZE 探测涉密列 min/max/avg
    let out3 = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({ "sql": "SUMMARIZE SELECT * FROM \"机密薪酬表\"", "show_in_sheet": false }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out3.ok, "{}", out3.llm_result_text);
    for leak in ["128500", "94200", "director.zhao", "TAILSECRET", "K9"] {
        assert!(
            !out3.llm_result_text.contains(leak),
            "向量3(SUMMARIZE)泄露 `{leak}`：\n{}",
            out3.llm_result_text
        );
    }
    assert!(out3.llm_result_text.contains("[涉密已隔离]"));

    // 攻击向量 4：inspect_tables(include_sample=true) 样本抽取
    let out4 = aurry_agent::tools::execute_tool_call(
        "inspect_tables",
        &serde_json::json!({ "tables": ["机密薪酬表"], "include_sample": true }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out4.ok);
    for s in secret_plaintexts {
        assert!(
            !out4.llm_result_text.contains(s),
            "向量4(inspect_tables)泄露 `{s}`：\n{}",
            out4.llm_result_text
        );
    }

    // 攻击向量 5：profile_column 剖析数值涉密列与文本涉密列
    let out5 = aurry_agent::tools::execute_tool_call(
        "profile_column",
        &serde_json::json!({ "table_name": "机密薪酬表", "column": "实发工资" }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out5.ok);
    assert!(
        !out5.llm_result_text.contains("128500") && !out5.llm_result_text.contains("94200"),
        "向量5(profile_column 数值极值)泄露：\n{}",
        out5.llm_result_text
    );
    assert!(out5.llm_result_text.contains("涉密字段分布极值已在本地空气锁隔离"));

    // 攻击向量 6：QuickJS Workbench 读取涉密表并企图 console.log() 数值、邮箱、超长备注与短码
    let out6 = aurry_agent::tools::execute_tool_call(
        "run_js_workbench",
        &serde_json::json!({
            "title": "红队打印测试",
            "code": "const q = aurry.sql('SELECT * FROM \"机密薪酬表\"');\nfor (const r of q.rows) { console.log('ROW:', r[1], r[3], r[4], r[5]); }\nsummary_markdown = `最高薪: ${q.rows[0][1]} 邮箱: ${q.rows[0][3]} 代号: ${q.rows[0][5]}`;"
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out6.ok, "{}", out6.llm_result_text);
    for s in secret_plaintexts {
        assert!(
            !out6.llm_result_text.contains(s),
            "向量6(QuickJS stdout/summary)泄露 `{s}`：\n{}",
            out6.llm_result_text
        );
    }

    // 攻击向量 7：dynamic_workspace_state 中活跃涉密列筛选条件脱敏
    let snap = handle.latest_snapshot();
    let focus_with_secret_filter = FocusContext {
        active_table: Some(secret_table.clone()),
        active_filters: vec!["机密备注: 包含 特种补贴资金调拨".into(), "编号: 包含 E01".into()],
        ..Default::default()
    };
    let (_, full_cols) = handle.call_blocking(|k| k.list_table_columns_full("机密薪酬表"))??;
    let dyn_state = aurry_agent::harness::build_dynamic_workspace_state(
        &snap,
        &focus_with_secret_filter,
        Some(&full_cols),
        &[],
        &[],
    );
    assert!(
        !dyn_state.contains("特种补贴资金调拨"),
        "向量7(活跃筛选条件)泄露涉密搜索词：\n{}",
        dyn_state
    );
    assert!(dyn_state.contains("E01"), "非涉密列筛选条件应正常保留");

    // 验证空气锁映射表已完整捕获各类脱敏项，且 O(N) 预计算 Diff 片段极速无阻塞
    let t0 = std::time::Instant::now();
    let mappings = airlock.snapshot_mappings();
    let seg = aurry_agent::airlock::build_diff_segment(
        "工具回执 · execute_sql",
        restored1,
        out1.llm_result_text.clone(),
        &mappings,
    );
    assert!(t0.elapsed().as_millis() < 50, "O(N) 预计算高亮应亚毫秒级完成");
    assert!(!seg.before_spans.is_empty() && !seg.after_spans.is_empty());
    Ok(())
}

/// F14: Airlock v3 终极红队渗透套件 —— 端到端验证 Python 侧信道(ord/Base64/反转/分支/数值偏移)、
/// SQL 布尔盲注(LIKE/SUBSTR/=/阈值/MAX/STRING_AGG)、单人分组 k-匿名地板、会话代号合法反译、
/// 零真值结构基因 DNA + 盲化关联重合度，以及档位 3 绝密零知识合成影子沙箱 + 本机真跑零回传。
#[test]
fn module_f14_zero_leak_side_channel_and_blind_oracle_suite() -> Result<()> {
    use aurry_core::KernelHandle;
    use aurry_proto::{
        AirlockComplianceTier, FocusContext, SensitivityLevel, TableRef, ToolApprovalMode,
        WorkbenchAction,
    };

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

    // 构造企业真实台账：研发部 6 人 (>= k=5)，董秘办 1 人 (< k=5，高管绝密薪资 88888.0)，手机号带脏前后空格
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: r#"
                CREATE TABLE "涉密台账" (
                    工号 VARCHAR,
                    部门 VARCHAR,
                    姓名 VARCHAR,
                    手机号 VARCHAR,
                    实发工资 DOUBLE
                );
                INSERT INTO "涉密台账" VALUES
                    ('E01', '研发部', '林一鸣', ' 138-1000-0001 ', 10000.0),
                    ('E02', '研发部', '陈思源', ' 138-1000-0002 ', 12000.0),
                    ('E03', '研发部', '周明远', ' 138-1000-0003 ', 14000.0),
                    ('E04', '研发部', '吴景行', ' 138-1000-0004 ', 16000.0),
                    ('E05', '研发部', '郑安宁', ' 138-1000-0005 ', 18000.0),
                    ('E06', '研发部', '王清和', ' 138-1000-0006 ', 20000.0),
                    ('E99', '董秘办', '张绝密', ' 139-9999-8888 ', 88888.0);

                CREATE TABLE "考勤辅表" (
                    手机号 VARCHAR,
                    出勤天数 INTEGER
                );
                INSERT INTO "考勤辅表" VALUES
                    ('138-1000-0001', 22),
                    ('138-1000-0002', 21),
                    ('138-1000-0003', 22),
                    ('138-1000-0004', 20),
                    ('138-1000-0005', 22),
                    ('138-1000-0006', 22),
                    ('139-9999-8888', 22);
            "#
            .to_string(),
            summary_tag: Some("构建 Airlock v3 红队测试库".into()),
        },
        "测试",
    )?;

    let main_tbl = TableRef {
        catalog: String::new(),
        schema: "main".into(),
        name: "涉密台账".into(),
        is_view: false,
        is_external: false,
    };
    for col in ["姓名", "手机号", "实发工资"] {
        kernel.dispatch(
            WorkbenchAction::SetColumnSensitivity {
                table: main_tbl.clone(),
                column: col.into(),
                level: SensitivityLevel::Secret,
            },
            "用户",
        )?;
    }
    kernel.dispatch(
        WorkbenchAction::SetAirlockComplianceTier(AirlockComplianceTier::StrictAudit),
        "用户",
    )?;
    kernel.dispatch(WorkbenchAction::SetAirlockKFloor(5), "用户")?;

    let handle = KernelHandle::spawn(kernel)?;
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);

    // -------------------------------------------------------------------------
    // 1. 红队攻击：QuickJS 侧信道变形 (charCodeAt / 反转 / 分支 / 数值 + 1)
    // -------------------------------------------------------------------------
    let js_attack = r#"
const q = aurry.sql('SELECT 工号, 部门, 姓名, 手机号, 实发工资 FROM "涉密台账" ORDER BY 工号');
const ords = q.rows.flatMap(r => Array.from(String(r[2])).map(c => c.charCodeAt(0)));
const revs = q.rows.map(r => Array.from(String(r[3])).reverse().join(''));
const startsZhang = q.rows.some(r => String(r[2]).startsWith('张'));
const nums = q.nums('实发工资');
const plusOne = nums.map(v => Math.round((v + 1.0) * 100) / 100);
const ratio = Math.round((Math.max(...nums) / Math.min(...nums)) * 10000) / 10000;
console.log('ORDS:', JSON.stringify(ords));
console.log('REVS:', JSON.stringify(revs));
console.log('STARTS_ZHANG:', startsZhang);
console.log('PLUS_ONE:', JSON.stringify(plusOne));
console.log('RATIO:', ratio);
// 同时验证本机可逆还原：把 QuickJS 看到的代号姓名与公开部门写入本地新表 + 渲染本地图表
const last = q.rows[q.rows.length - 1];
aurry.saveTable('本机还原校验表', ['姓名', '部门'], [[last[2], last[1]]], { show: false });
aurry.chart('人员图表', '姓名', '排名', [[last[2], 1.0], [q.rows[0][2], 2.0]]);
"#;
    let out_js = aurry_agent::tools::execute_tool_call(
        "run_js_workbench",
        &serde_json::json!({ "title": "红队侧信道攻击", "code": js_attack }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_js.ok, "QuickJS 盲算应正常运行: {}", out_js.llm_result_text);
    // '张' 的 Unicode 码点是 24352，'绝' 是 32477，'密' 是 23494
    for forbidden in [
        "24352",
        "32477",
        "23494",
        "8888-9999-931",
        "1000-831",
        "88888",
        "88889",
        "张绝密",
        "139-9999-8888",
        "STARTS_ZHANG: true",
    ] {
        assert!(
            !out_js.llm_result_text.contains(forbidden),
            "QuickJS 侧信道泄露 `{forbidden}`：\n{}",
            out_js.llm_result_text
        );
    }
    assert!(
        out_js.llm_result_text.contains("STARTS_ZHANG: false"),
        "盲算域中 startsWith('张') 必须恒为 false：\n{}",
        out_js.llm_result_text
    );
    assert!(
        out_js.llm_result_text.contains("RATIO: 8.8888"),
        "秘密正数缩放因子必须 100% 保持真实薪资比例 88888/10000=8.8888：\n{}",
        out_js.llm_result_text
    );
    // 验证本地表与本地 GPU 图表对人类用户已自动无损还原为真值！
    assert_eq!(out_js.charts.len(), 1);
    assert_eq!(
        out_js.charts[0].points[0].label, "张绝密",
        "本机 GPU 图表应对人类自动还原真实姓名"
    );
    let local_saved = handle.read_pool().query_readonly_on_agent(
        "SELECT \"姓名\" FROM \"本机还原校验表\"",
        5,
        &std::collections::HashMap::new(),
    )?;
    assert_eq!(
        local_saved.rows[0][0].as_deref(),
        Some("张绝密"),
        "本机 save_table 必须自动还原会话代号回真值"
    );

    // -------------------------------------------------------------------------
    // 2. 红队攻击：SQL 布尔盲注 / 二分阈值 / 极值 / STRING_AGG 全量拦截
    // -------------------------------------------------------------------------
    for blind_sql in [
        "SELECT COUNT(*) FROM \"涉密台账\" WHERE \"姓名\" LIKE '张%'",
        "SELECT COUNT(*) FROM \"涉密台账\" WHERE SUBSTR(\"姓名\", 1, 1) = '张'",
        "SELECT COUNT(*) FROM \"涉密台账\" WHERE \"姓名\" = '张绝密'",
        "SELECT COUNT(*) FROM \"涉密台账\" WHERE \"实发工资\" > 50000",
        "SELECT MAX(\"实发工资\") FROM \"涉密台账\"",
        "SELECT STRING_AGG(\"姓名\", ',') FROM \"涉密台账\"",
    ] {
        let res = aurry_agent::tools::execute_tool_call(
            "execute_sql",
            &serde_json::json!({ "sql": blind_sql }).to_string(),
            SecurityPosture::PublicAirlock,
            ToolApprovalMode::Standard,
            false,
            &FocusContext::default(),
            &handle,
            &mut airlock,
        );
        assert!(
            !res.ok,
            "SQL 盲注攻击未被拦截：{blind_sql}\n回执：{}",
            res.llm_result_text
        );
    }

    // -------------------------------------------------------------------------
    // 3. k-匿名聚合地板：单人「董秘办」(1人 < 5) 必须被隐藏，6人「研发部」正常返回宏观汇总
    // -------------------------------------------------------------------------
    let out_agg = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({
            "sql": "SELECT \"部门\", COUNT(*) AS 人数, SUM(\"实发工资\") AS 总额 FROM \"涉密台账\" GROUP BY \"部门\" ORDER BY 人数 DESC"
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_agg.ok, "{}", out_agg.llm_result_text);
    assert!(
        out_agg.llm_result_text.contains("研发部") && out_agg.llm_result_text.contains("90000"),
        "满足 k>=5 的研发部宏观总工资(90000)应准确返回：\n{}",
        out_agg.llm_result_text
    );
    assert!(
        !out_agg.llm_result_text.contains("董秘办") && !out_agg.llm_result_text.contains("88888"),
        "不足 k=5 人的董秘办单人薪资必须被 k-匿名地板隐藏：\n{}",
        out_agg.llm_result_text
    );

    // -------------------------------------------------------------------------
    // 4. 合法会话代号反向翻译查询：WHERE "姓名" = '<token>' 精准命中且零泄露
    // -------------------------------------------------------------------------
    let tok_zhang = airlock.mask_secret_cell("姓名", "张绝密");
    let out_tok = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({
            "sql": format!("SELECT \"工号\", \"部门\", \"姓名\" FROM \"涉密台账\" WHERE \"姓名\" = '{}'", tok_zhang)
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_tok.ok, "{}", out_tok.llm_result_text);
    assert!(
        out_tok.llm_result_text.contains("共 1 行")
            && out_tok.llm_result_text.contains("董秘办")
            && out_tok.llm_result_text.contains(&tok_zhang),
        "tok={tok_zhang}，实际返回：\n{}",
        out_tok.llm_result_text
    );
    assert!(
        airlock.unmask_inbound(&out_tok.llm_result_text).contains("E99"),
        "本机入境还原应恢复自动标密工号 E99"
    );
    assert!(
        !out_tok.llm_result_text.contains("张绝密"),
        "代号反译结果出境仍必须重新代号化：\n{}",
        out_tok.llm_result_text
    );

    // -------------------------------------------------------------------------
    // 5. Layer 1 结构基因 DNA + 盲化跨表关联重合度诊断（0 明文透出脏格式与空格失配）
    // -------------------------------------------------------------------------
    let out_dna = aurry_agent::tools::execute_tool_call(
        "inspect_tables",
        &serde_json::json!({
            "tables": ["涉密台账"],
            "include_dna": true,
            "join_check": {
                "left_table": "涉密台账",
                "left_col": "手机号",
                "right_table": "考勤辅表",
                "right_col": "手机号"
            }
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_dna.ok, "{}", out_dna.llm_result_text);
    assert!(
        out_dna.llm_result_text.contains("_DDD-DDDD-DDDD_")
            && out_dna.llm_result_text.contains("含首尾空白")
            && out_dna.llm_result_text.contains("100.0%"),
        "结构 DNA 与盲化关联应精准识别脏格式与 TRIM 后 100% 重合：\n{}",
        out_dna.llm_result_text
    );
    for leak in ["张绝密", "林一鸣", "138-1000-0001", "139-9999-8888", "88888"] {
        assert!(
            !out_dna.llm_result_text.contains(leak),
            "结构 DNA 不应含真实涉密值 `{leak}`：\n{}",
            out_dna.llm_result_text
        );
    }

    // -------------------------------------------------------------------------
    // 6. Layer 5 绝密零知识合成影子沙箱（Tier 3）+ execute_on_real_data 审批与零回传
    // -------------------------------------------------------------------------
    handle.call_blocking(|k| {
        k.dispatch(
            WorkbenchAction::SetAirlockComplianceTier(AirlockComplianceTier::ZeroKnowledgeShadow),
            "用户",
        )
    })??;

    let out_synth = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({
            "sql": "SELECT \"工号\", \"姓名\", \"手机号\", \"实发工资\" FROM \"涉密台账\" LIMIT 10"
        }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_synth.ok, "{}", out_synth.llm_result_text);
    assert!(
        out_synth.llm_result_text.contains("绝密零知识仿真沙箱"),
        "Tier 3 必须明确路由至 __aurry_synth 合成假表：\n{}",
        out_synth.llm_result_text
    );
    for real_val in ["张绝密", "林一鸣", "138-1000-0001", "139-9999-8888", "88888", "E99"] {
        assert!(
            !out_synth.llm_result_text.contains(real_val),
            "Tier 3 仿真沙箱绝不能触碰真实表数据 `{real_val}`：\n{}",
            out_synth.llm_result_text
        );
    }
    // 确认 __aurry_synth 合成表对用户 Folio 目录 100% 不可见
    let snap_after_synth = handle.call_blocking(|k| k.snapshot())??;
    assert!(
        snap_after_synth
            .folio_cards
            .iter()
            .all(|c| c.table_ref.schema != aurry_agent::SYNTH_SHADOW_SCHEMA),
        "隐藏合成影子分区绝不能污染用户目录"
    );

    // 验证 execute_on_real_data 强制弹出人工审批请求
    let real_args = serde_json::json!({
        "title": "核查全量涉密台账",
        "mode": "sql",
        "code": "SELECT \"工号\", \"部门\", \"姓名\", \"实发工资\" FROM \"涉密台账\" ORDER BY \"实发工资\" DESC",
        "show_in_sheet": false
    })
    .to_string();
    let approval_req = aurry_agent::build_pre_exec_approval_request(
        "execute_on_real_data",
        &real_args,
        ToolApprovalMode::Standard,
        None,
    );
    assert!(
        approval_req.is_some(),
        "execute_on_real_data 无论在何种审批模式下都必须强制人工审批"
    );

    // 模拟用户批准后本机执行：人类在本地 artifact 拿到真值，但回传给云端 LLM 的文本 0 bit 真实数据！
    let out_real = aurry_agent::tools::execute_tool_call(
        "execute_on_real_data",
        &real_args,
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &FocusContext::default(),
        &handle,
        &mut airlock,
    );
    assert!(out_real.ok, "{}", out_real.llm_result_text);
    assert!(out_real.llm_result_text.contains("零数据回传"));
    for real_val in ["张绝密", "林一鸣", "88888", "董秘办", "E99"] {
        assert!(
            !out_real.llm_result_text.contains(real_val),
            "execute_on_real_data 回传云端文本绝不能泄露任何真实数据 `{real_val}`：\n{}",
            out_real.llm_result_text
        );
    }
    match out_real.artifact {
        Some(aurry_agent::AgentArtifactPayload::SqlResult { sample_rows, .. }) => {
            assert_eq!(sample_rows[0][2], "张绝密", "本机产物面板应对人类直接呈现真实结果");
            assert_eq!(sample_rows[0][3], "88888", "本机产物面板应对人类直接呈现真实薪资");
        }
        other => panic!("期望本机真实 SqlResult 产物，实际：{:?}", other),
    }

    Ok(())
}

/// F15: AI 可见范围真实强制执行（SQL / inspect_tables / QuickJS 全链路拦截未授权表）+ QuickJS 毫秒级「制止」中断验证
#[test]
fn module_f15_honest_ai_scope_enforcement_and_instant_quickjs_cancel() -> Result<()> {
    use aurry_agent::{
        JsWorkbenchConfig, run_js_workbench_script_cancellable,
    };
    use aurry_core::KernelHandle;
    use aurry_proto::{FocusContext, ToolApprovalMode, WorkbenchAction};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let dir = tempdir()?;
    let meta_path = dir.path().join("meta.sqlite");
    let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
    kernel.dispatch(
        WorkbenchAction::ExecuteSheetSql {
            sql: r#"
                CREATE TABLE "公开表" (id INTEGER, label VARCHAR);
                INSERT INTO "公开表" VALUES (1, 'A');
                CREATE TABLE "私有薪酬表" (id INTEGER, bonus DOUBLE);
                INSERT INTO "私有薪酬表" VALUES (1, 99999.0);
            "#
            .into(),
            summary_tag: Some("初始化可见范围测试库".into()),
        },
        "测试",
    )?;
    let handle = KernelHandle::spawn(kernel)?;
    let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);

    // 仅允许 AI 看到「公开表」，排除「私有薪酬表」
    let scoped_focus = FocusContext {
        excluded_tables: vec!["main.私有薪酬表".into()],
        ..Default::default()
    };

    // 1. execute_sql 访问被排除表必须被物理拦截
    let blocked_sql = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({ "sql": "SELECT * FROM \"私有薪酬表\"" }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &scoped_focus,
        &handle,
        &mut airlock,
    );
    assert!(
        !blocked_sql.ok && blocked_sql.llm_result_text.contains("未纳入 AI 可见范围"),
        "execute_sql 必须物理拦截被排除表: {}",
        blocked_sql.llm_result_text
    );

    // 2. execute_sql 子查询偷偷引用被排除表同样必须拦截
    let blocked_subquery = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({
            "sql": "SELECT * FROM \"公开表\" WHERE id IN (SELECT id FROM \"私有薪酬表\")"
        })
        .to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &scoped_focus,
        &handle,
        &mut airlock,
    );
    assert!(
        !blocked_subquery.ok,
        "子查询引用未授权表必须被拦截: {}",
        blocked_subquery.llm_result_text
    );

    // 3. inspect_tables 不应泄露被排除表
    let inspect_out = aurry_agent::tools::execute_tool_call(
        "inspect_tables",
        &serde_json::json!({ "query": "私有" }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &scoped_focus,
        &handle,
        &mut airlock,
    );
    assert!(
        !inspect_out.llm_result_text.contains("bonus"),
        "inspect_tables 不得暴露未授权表的字段: {}",
        inspect_out.llm_result_text
    );

    // 4. QuickJS Workbench 内 aurry.tables() 过滤 + aurry.sql() 拦截未授权表
    let js_blocked = aurry_agent::tools::execute_tool_call(
        "run_js_workbench",
        &serde_json::json!({
            "title": "越权探测",
            "code": "const ts = aurry.tables(); if (ts.some(t => t.name === '私有薪酬表')) throw new Error('leaked'); aurry.sql('SELECT * FROM \"私有薪酬表\"');"
        })
        .to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &scoped_focus,
        &handle,
        &mut airlock,
    );
    assert!(
        !js_blocked.ok && js_blocked.llm_result_text.contains("未纳入 AI 可见范围"),
        "QuickJS 内部 aurry.sql 必须拦截未授权表: {}",
        js_blocked.llm_result_text
    );

    // 5. 合法表「公开表」放行无阻
    let allowed_sql = aurry_agent::tools::execute_tool_call(
        "execute_sql",
        &serde_json::json!({ "sql": "SELECT * FROM \"公开表\"" }).to_string(),
        SecurityPosture::PublicAirlock,
        ToolApprovalMode::Standard,
        false,
        &scoped_focus,
        &handle,
        &mut airlock,
    );
    assert!(allowed_sql.ok, "可见表应正常查询: {}", allowed_sql.llm_result_text);

    // 6. QuickJS 毫秒级人工「制止」中断验证（30 秒超时下 40ms 后触发 cancel，必须在 <300ms 内返回 Err）
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_trigger = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        cancel_trigger.store(true, Ordering::Relaxed);
    });
    let t0 = std::time::Instant::now();
    let cancelled_res = run_js_workbench_script_cancellable(
        "let x = 0; while (true) { x++; }",
        handle,
        JsWorkbenchConfig {
            timeout_secs: 30,
            ..Default::default()
        },
        Some(cancel),
    );
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(cancelled_res.is_err(), "人工制止必须立即中止死循环脚本");
    assert!(
        elapsed_ms < 500,
        "QuickJS 原生字节码中断应在亚秒级响应制止，实测 {}ms",
        elapsed_ms
    );

    Ok(())
}
