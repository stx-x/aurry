pub mod airlock;
pub mod harness;
pub mod llm;
pub mod llm_probe;
pub mod llm_wire;
pub mod python_bridge;
pub mod python_sandbox;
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
    AgentEvent, AgentRuntime, AgentSessionState, HarnessPhase, HarnessStateMachine,
    HarnessTransition, HistoryTurnBrief, ToolApprovalDecision, ToolApprovalRequest,
    UserDecisionOption, UserDecisionRequest, build_context_lens_snapshot,
    build_pre_exec_approval_request, compute_contextual_chips, estimate_cjk_tokens,
    infer_chart_spec_from_table, parse_ai_suggestion_chips, parse_ask_user_args,
};
pub use llm::{
    ChatMessage, LlmStreamOutput, ToolCallItem, ToolDefinition, probe_llm_endpoint_and_models,
    test_llm_connectivity,
};
pub use python_bridge::{
    BridgeActionRecord, PythonSyntaxDiagnostic, PythonWorkbenchConfig, PythonWorkbenchOutput,
    SHADOW_STAGE_SCHEMA, check_python_syntax_with_ruff, run_workbench_script,
    run_workbench_script_cancellable, run_workbench_script_with_airlock,
};
pub use python_sandbox::{PythonSandboxOutput, run_cleaning_script};
pub use sql_guard::{
    HardenedSql, SqlGuardVerdict, classify_sql_ast, harden_secret_sql_for_airlock,
    propagate_secret_taint_to_columns, propagate_secret_taint_to_columns_ext,
    rewrite_sql_tables_to_schema,
};
pub use tools::{
    AgentArtifactPayload, AskUserArgs, AskUserOption, ToolExecutionOutcome,
    build_unified_tool_definitions, json_schema_for_tool,
};
