//! 工作区领域子状态容器（将 `AurryWorkspace` 从 120+ 平铺字段收口为 5 大高内聚领域舱 + 顶层 Shell 路由）
//!
//! 架构不变量：
//! - 顶层 `AurryWorkspace` 仅保留 Shell 路由、公共底盘与 5 个领域容器（顶层字段 <= 24，由 `ds::guard` 门禁锁死）；
//! - 所有瞬态异步任务槽集中托管于 [`WorkspaceTasks`]，切表/切库/关窗时可一次性级联取消，零孤儿任务泄露。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use aurry_agent::{AgentRuntime, AgentSessionState};
use aurry_proto::{
    AirlockDiffReport, AssetClassificationItem, ColumnProfile, ContextualChip, ExportColumnPlan,
    ExportFormat, ExportOptions, LlmProbeReport, SchemaCompletionItem, SheetPage, SpatialStage,
    TableRef, TemporalGranularity,
};
use gpui_kit::component::input::{EditorState, InputState, TextareaState};
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::slider::SliderState;
use gpui_kit::{Bounds, Entity, Pixels, ScrollHandle, Task, UniformListScrollHandle};
use moka::sync::Cache;
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::agent_view::{AgentRightTab, AgentSessionRecord, AgentTurnRecord, ArtifactChartMode};
use crate::control_view::SecuritySubTab;
use crate::latest_task::LatestTask;
use crate::workspace::{ActiveHeavyOp, CodeChamberMode, ControlSection, LiveGlobalFilterState, PythonEditorRunResult};
use crate::workspace_io_studio::{ExportCenterTab, ImportCenterTab, ImportQueueFilter};

/// 表格工作台领域状态：64 位双轴虚拟视口、2D 瓦片缓存、筛选/画像、Spotlight 与 SQL/Python 代码舱
pub(crate) struct SheetDomainState {
    pub(crate) focused_sheet_column: Option<String>,
    pub(crate) sql_pane_open: bool,
    pub(crate) code_chamber_mode: CodeChamberMode,
    pub(crate) sql_editor: Entity<EditorState>,
    pub(crate) python_editor: Entity<EditorState>,
    pub(crate) last_sql_error: Option<String>,
    pub(crate) last_python_output: Option<PythonEditorRunResult>,
    pub(crate) python_running: bool,
    pub(crate) python_started_at: Option<Instant>,
    pub(crate) python_cancel_flag: Option<Arc<AtomicBool>>,
    pub(crate) completion_items_shared: Arc<Mutex<Vec<SchemaCompletionItem>>>,
    pub(crate) chamber: crate::chamber_workbench::ChamberWorkbenchState,

    pub(crate) open_filter_column: Option<(String, f32)>,
    pub(crate) column_filter_input: Entity<InputState>,
    pub(crate) filter_error_msg: Option<String>,

    pub(crate) column_profile: Option<ColumnProfile>,
    pub(crate) profile_loading_col: Option<String>,
    pub(crate) profile_temporal_granularity: TemporalGranularity,
    pub(crate) copied_flash_cell: Option<(usize, usize)>,

    pub(crate) col_widths: HashMap<String, f32>,
    pub(crate) resizing_col: Option<(String, f32, f32)>,
    pub(crate) selection_anchor: Option<(usize, usize)>,
    pub(crate) selection_focus: Option<(usize, usize)>,
    pub(crate) highlighted_sheet_row: Option<u64>,
    pub(crate) highlighted_sheet_col: Option<usize>,

    pub(crate) column_spotlight_open: bool,
    pub(crate) column_spotlight_input: Entity<InputState>,
    pub(crate) sheet_search_open: bool,
    pub(crate) sheet_search_input: Entity<InputState>,
    pub(crate) spotlight_anim_epoch: u64,
    pub(crate) live_filter: Option<LiveGlobalFilterState>,

    pub(crate) sheet_viewport_top_row: u64,
    pub(crate) sheet_viewport_sub_px: f32,
    pub(crate) sheet_viewport_bounds: Arc<Mutex<Bounds<Pixels>>>,
    pub(crate) sheet_vtrack_bounds: Arc<Mutex<Bounds<Pixels>>>,
    pub(crate) sheet_vscroll_dragging: Option<f32>,
    pub(crate) sheet_h_scroll_handle: ScrollHandle,
    pub(crate) diff_scroll_handle: UniformListScrollHandle,
    pub(crate) diff_h_scroll_handle: ScrollHandle,

    pub(crate) sheet_tile_cache: Cache<(u64, usize), Arc<Vec<Vec<Option<String>>>>>,
    pub(crate) sheet_fetch_in_flight: bool,
    pub(crate) sheet_desired_tiles: Vec<(u64, usize)>,
    pub(crate) sheet_cached_col_widths: Vec<f32>,
    pub(crate) sheet_cached_col_widths_epoch: u64,
    pub(crate) sheet_epoch: u64,
    pub(crate) sheet_fetch_cancel: CancellationToken,
}

/// 单个并发运行中的后台星轨会话句柄（切换会话不中断；Drop 时自动回收 Task）
pub(crate) struct RunningAgentSession {
    pub(crate) turn_id: usize,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) started_at: Instant,
    pub(crate) _task: Task<()>,
}

/// 智能助手与多轮星轨会话领域状态
pub(crate) struct AgentDomainState {
    pub(crate) agent_runtime: Arc<AgentRuntime>,
    pub(crate) agent_session_state: Arc<Mutex<AgentSessionState>>,
    pub(crate) active_agent_session_uid: String,
    pub(crate) active_agent_session_ws_key: String,
    pub(crate) active_agent_session_ws_label: String,
    pub(crate) agent_turns: Vec<AgentTurnRecord>,
    pub(crate) agent_sessions: Vec<AgentSessionRecord>,
    pub(crate) next_agent_session_id: usize,
    pub(crate) agent_session_menu_open: bool,
    pub(crate) selected_agent_turn: Option<usize>,
    /// 按 `session_uid` 托管的并发运行会话表（支持多个星轨会话同时后台推演，切换绝不打断）
    pub(crate) running_sessions: HashMap<String, RunningAgentSession>,
    pub(crate) agent_floating_bubble_open: bool,
    pub(crate) agent_thinking_expanded: HashSet<usize>,
    pub(crate) agent_right_tab: AgentRightTab,
    pub(crate) agent_right_pane_open: bool,
    pub(crate) agent_chart_mode: ArtifactChartMode,
    pub(crate) agent_resizable_state: Entity<ResizableState>,
    pub(crate) agent_scroll_handle: ScrollHandle,
    pub(crate) agent_auto_follow: bool,
    pub(crate) agent_scroll_show_bottom_pill: bool,
    /// 当前会话离开沉浸页或切换会话时捕获的精确滚动像素锚点，返回时布局完成后无抖动还原
    pub(crate) saved_scroll_y: Option<f32>,
    pub(crate) pending_scroll_restore: bool,
    pub(crate) unread_while_scrolled: bool,
    pub(crate) hud_reply_scroll_handle: ScrollHandle,
    pub(crate) hud_reply_auto_follow: bool,
    pub(crate) selected_artifact_step: HashMap<usize, Option<usize>>,
    pub(crate) ai_excluded_tables: HashSet<String>,
    pub(crate) agent_lens_search_input: Entity<InputState>,
    pub(crate) ai_suggestions_cache: HashMap<String, Vec<ContextualChip>>,
    pub(crate) ai_suggestions_loading_key: Option<String>,
    pub(crate) agent_model_menu_open: bool,
}

/// 设置中心、涉密护栏治理台与大模型连接控制面领域状态
pub(crate) struct ControlDomainState {
    pub(crate) control_section: ControlSection,
    pub(crate) security_subtab: SecuritySubTab,
    /// 记录进入设置页前的原舞台（从沉浸对话进设置后返回仍直达沉浸对话）
    pub(crate) pre_control_stage: Option<SpatialStage>,
    pub(crate) asset_radar_items: Vec<AssetClassificationItem>,
    pub(crate) asset_radar_search_input: Entity<InputState>,
    pub(crate) airlock_sim_input: Entity<TextareaState>,
    pub(crate) airlock_sim_entities: Vec<(String, String)>,
    pub(crate) airlock_sim_cache: Mutex<Option<(String, AirlockDiffReport, bool)>>,
    pub(crate) selected_audit_log_id: Option<i64>,
    pub(crate) session_airlock_diffs: Vec<(String, AirlockDiffReport)>,
    pub(crate) ui_font_slider: Entity<SliderState>,
    pub(crate) editor_font_slider: Entity<SliderState>,
    pub(crate) chat_font_slider: Entity<SliderState>,
    pub(crate) llm_temp_slider: Entity<SliderState>,
    pub(crate) llm_custom_prompt_input: Entity<InputState>,
    pub(crate) intranet_cidr_input: Entity<InputState>,
    pub(crate) font_search_input: Entity<InputState>,
    pub(crate) font_picker_open: bool,
    pub(crate) vault_label_input: Entity<InputState>,
    pub(crate) vault_password_input: Entity<InputState>,
    pub(crate) llm_custom_name_input: Entity<InputState>,
    pub(crate) llm_base_url_input: Entity<InputState>,
    pub(crate) llm_model_input: Entity<InputState>,
    pub(crate) llm_api_key_input: Entity<InputState>,
    pub(crate) llm_test_status: Option<(bool, String)>,
    pub(crate) llm_probe_report: Option<LlmProbeReport>,
    pub(crate) llm_testing: bool,
    pub(crate) secret_term_input: Entity<InputState>,
    pub(crate) memory_title_input: Entity<InputState>,
    pub(crate) memory_content_input: Entity<InputState>,
    pub(crate) skill_trigger_input: Entity<InputState>,
    pub(crate) skill_prompt_input: Entity<InputState>,
}

/// 批量导入暂存与对偶批量导出工作台领域状态
pub(crate) struct IoTransferState {
    pub(crate) import_table_name_input: Entity<InputState>,
    pub(crate) import_header_row_input: Entity<InputState>,
    pub(crate) import_merged_name_input: Entity<InputState>,
    pub(crate) import_new_schema_input: Entity<InputState>,
    pub(crate) import_schema_popover_open: bool,
    pub(crate) import_password_pool_input: Entity<TextareaState>,
    pub(crate) import_remember_password: bool,
    pub(crate) import_search_input: Entity<InputState>,
    pub(crate) import_queue_filter: ImportQueueFilter,
    pub(crate) import_center_tab: ImportCenterTab,
    pub(crate) import_queue_scroll_handle: UniformListScrollHandle,
    pub(crate) import_inspect_scroll_handle: UniformListScrollHandle,
    pub(crate) import_inspect_h_scroll_handle: ScrollHandle,
    pub(crate) import_editing_col_source: Option<String>,
    pub(crate) import_col_rename_input: Entity<InputState>,
    pub(crate) export_popover_open: bool,
    pub(crate) export_mask_secret: bool,
    pub(crate) sheet_export_full_table: bool,
    pub(crate) folio_export_popover_open: bool,
    pub(crate) folio_export_selected: HashSet<TableRef>,
    pub(crate) folio_export_format: ExportFormat,
    pub(crate) folio_export_excel_per_file: bool,
    pub(crate) folio_export_list_scroll_handle: UniformListScrollHandle,
    pub(crate) folio_export_search_input: Entity<InputState>,
    pub(crate) export_inspected_table: Option<TableRef>,
    pub(crate) export_inspect_page: Option<SheetPage>,
    pub(crate) export_inspect_scroll_handle: UniformListScrollHandle,
    pub(crate) export_inspect_h_scroll_handle: ScrollHandle,
    pub(crate) export_schema_filter: Option<(String, String)>,
    pub(crate) export_split_column: Option<String>,
    pub(crate) export_split_per_file: bool,
    pub(crate) export_split_search_input: Entity<InputState>,
    pub(crate) export_center_tab: ExportCenterTab,
    pub(crate) export_options: ExportOptions,
    pub(crate) export_table_column_plans: HashMap<TableRef, Vec<ExportColumnPlan>>,
    pub(crate) export_hide_excluded_in_preview: bool,
    pub(crate) export_editing_col_source: Option<String>,
    pub(crate) export_col_alias_input: Entity<InputState>,
}

/// 统一结构化异步任务槽容器（全部瞬态 GPUI 后台任务均收口至此，Drop 即取消）
pub(crate) struct WorkspaceTasks {
    pub(crate) action_slot: LatestTask,
    pub(crate) import_slot: LatestTask,
    pub(crate) view_accel_slot: LatestTask,
    pub(crate) sheet_tile_slot: LatestTask,
    pub(crate) profile_slot: LatestTask,
    pub(crate) export_slot: LatestTask,
    pub(crate) agent_scroll_restore_slot: LatestTask,
    pub(crate) agent_snap_refresh_slot: LatestTask,
    pub(crate) agent_stream_ticker_slot: LatestTask,
    pub(crate) ai_suggestions_slot: LatestTask,
    pub(crate) python_slot: LatestTask,
    pub(crate) heavy_op_slot: LatestTask,
    pub(crate) live_filter_slot: LatestTask,
    pub(crate) first_row_fx_slot: LatestTask,
    pub(crate) copied_flash_slot: LatestTask,
    pub(crate) toast_slot: LatestTask,
    pub(crate) active_heavy_op: Option<ActiveHeavyOp>,
    pub(crate) _kernel_event_task: Task<()>,
}
