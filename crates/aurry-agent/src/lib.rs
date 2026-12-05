pub mod airlock;
pub mod harness;
pub mod js_bridge;
pub mod js_sandbox;
pub mod llm;
pub mod llm_probe;
pub mod llm_wire;
pub mod sql_guard;
pub mod structural_dna;
pub mod synthetic_shadow;
pub mod tools;

pub use airlock::{
    AirlockMaskStats, AirlockSession, StreamingAirlockDecoder, check_endpoint_network_gate,
    simulate_airlock_mask,
};
pub use structural_dna::{
    ColumnStructuralDna, JoinOverlapReport, PatternSkeletonEntry, SafeNumericQuantiles,
    TableStructuralDna, compute_blinded_join_overlap, compute_structural_dna_from_page,
    compute_table_structural_dna, extract_pattern_skeleton, round_significant_digits,
};
pub use synthetic_shadow::{
    DEFAULT_SYNTH_ROW_COUNT, SYNTH_SHADOW_SCHEMA, ensure_synthetic_shadow_tables,
    synthesize_rows_from_dna, synthesize_value_from_skeleton,
};
pub use harness::{
    AgentCancelHandle, AgentEvent, AgentRuntime, AgentSessionState, HarnessPhase,
    HarnessStateMachine, HarnessTransition, HistoryTurnBrief, ToolApprovalDecision,
    ToolApprovalRequest, UserDecisionOption, UserDecisionRequest, build_context_lens_snapshot,
    build_pre_exec_approval_request, compute_contextual_chips, estimate_cjk_tokens,
    infer_chart_spec_from_table, parse_ai_suggestion_chips, parse_ask_user_args,
};
pub use js_bridge::{
    BridgeActionRecord, JsWorkbenchConfig, JsWorkbenchOutput, SHADOW_STAGE_SCHEMA,
    ensure_sql_respects_ai_scope, is_table_ref_excluded, run_js_workbench_script,
    run_js_workbench_script_cancellable, run_js_workbench_script_with_airlock,
};
pub use js_sandbox::{
    JsSandboxOutput, run_js_cleaning_script, run_js_cleaning_script_cancellable,
    run_js_cleaning_script_with_limits,
};
pub use llm::{
    ChatMessage, LlmStreamOutput, ToolCallItem, ToolDefinition, probe_llm_endpoint_and_models,
    test_llm_connectivity,
};
pub use sql_guard::{
    HardenedSql, SqlGuardVerdict, classify_sql_ast, harden_secret_sql_for_airlock,
    propagate_secret_taint_to_columns, propagate_secret_taint_to_columns_ext,
    rewrite_sql_tables_to_schema,
};
pub use tools::{
    AgentArtifactPayload, AskUserArgs, AskUserOption, ToolExecutionOutcome,
    build_unified_tool_definitions, json_schema_for_tool,
};
