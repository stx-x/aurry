use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aurry_agent::{
    AgentArtifactPayload, AgentEvent, AgentRuntime, AgentSessionState, PythonWorkbenchConfig,
    infer_chart_spec_from_table, run_workbench_script_cancellable,
};
use aurry_core::{KernelHandle, WorkbenchSnapshot};
use aurry_proto::{
    AirlockDiffReport, AppSettings, AssetClassificationItem, ColumnProfile, ContextualChip,
    CustomLlmEndpoint, ExportFormat, ExportOptions, FocusContext, InlineTweakSpan, LlmConfig,
    LlmProbeReport, LlmProviderPreset, LlmProviderSavedProfile, LlmWireFormat, ProbedModelInfo,
    SchemaCompletionItem, SheetPage, SpatialStage, TableRef, TemporalGranularity, ThemePreference,
    WorkbenchAction, WorkspaceKind, format_token_count_short,
};
use aurry_storage::cn_format::{format_audit_timestamp, format_cn_rows};
use aurry_storage::{is_supported_tabular_path, quote_ident};
use gpui_kit::assets::IconName;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::{EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use moka::sync::Cache;
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::agent_view::{
    AgentArtifact, AgentExecutionStep, AgentRightTab, AgentSessionRecord, AgentStepTrace,
    AgentTurnRecord, ArtifactChartMode, PendingUserDecision,
};
use crate::ascii_pond::{AmbientPondView, AsciiPondEngine};
use crate::control_view::SecuritySubTab;
use crate::palette::{InkPalette, TypeScale};
use crate::sql_lsp::{
    PythonLspProvider, SqlLspCompletionProvider, apply_duckdb_diagnostic,
    apply_ruff_python_diagnostics, clear_duckdb_diagnostics,
};
use crate::ui_kit::{resolve_editor_font_family, vec_icon};
use crate::{
    CopySelectionTsv, EscapeBack, FocusOmniInput, OpenControlStage, OpenSheetSearch, RunActiveSql,
    ToggleAgentSpace, ToggleSqlChamber, ToggleSqlComment,
};

/// 旗舰设置中心三大独立模块导航
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ControlSection {
    #[default]
    General,
    Security,
    Assistant,
}

/// 顶部代码舱双引擎模式（SQL 原生查询 ⇄ Python Workbench 剧本）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CodeChamberMode {
    #[default]
    Sql,
    Python,
}

/// 本地 Python 编辑器执行回执（零阻塞异步返回后渲染于代码舱底部控制台）
#[derive(Debug, Clone)]
pub(crate) struct PythonEditorRunResult {
    pub(crate) ok: bool,
    pub(crate) elapsed_ms: u64,
    pub(crate) summary: String,
    pub(crate) stdout: String,
    pub(crate) created_tables: Vec<(String, u64)>,
    pub(crate) exported_files: Vec<String>,
    pub(crate) charts_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeavyOpKind {
    Write,
    Export,
    Python,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveHeavyOp {
    pub(crate) id: u64,
    pub(crate) label: String,
    pub(crate) started_at: Instant,
    pub(crate) kind: HeavyOpKind,
}

/// 实时流式全表筛选态（回车瞬间清空表格 -> 命中一行即加入一行 -> 首行抵达触发科幻光学放大镜聚焦）
pub(crate) struct LiveGlobalFilterState {
    pub seq: u64,
    pub query: String,
    pub rows: Vec<Vec<Option<String>>>,
    pub total_matched: u64,
    pub scanning: bool,
    pub stopped_early: bool,
    pub started_at: Instant,
    pub elapsed_ms: u64,
    pub cancel_flag: Arc<AtomicBool>,
}

pub struct AurryWorkspace {
    pub(crate) kernel: KernelHandle,
    pub(crate) snapshot: WorkbenchSnapshot,
    pub(crate) focus_handle: FocusHandle,

    /// 全屏画卷当前选中的 Schema 过滤（`None` 表示全部）与虚拟滚动/快搜状态
    pub(crate) selected_schema_filter: Option<(String, String)>,
    pub(crate) folio_list_scroll_handle: UniformListScrollHandle,
    pub(crate) folio_search_input: Entity<InputState>,
    /// 左上角数据库切换面板开关
    pub(crate) db_menu_open: bool,

    /// 唯一稳定业务基准页（永远只记录 Folio 或 Sheet，彻底消灭 设置⇄沉浸 互相卡死死循环）
    pub(crate) base_stage: SpatialStage,

    /// 全屏沉浸式与悬浮对话流（星轨协同 v2 真流式 Agent Harness + 跨重启持久化多会话）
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
    pub(crate) agent_streaming_cancel: Option<Arc<AtomicBool>>,
    pub(crate) agent_floating_bubble_open: bool,
    pub(crate) agent_thinking_expanded: HashSet<usize>,
    pub(crate) agent_right_tab: AgentRightTab,
    pub(crate) agent_right_pane_open: bool,
    pub(crate) agent_chart_mode: ArtifactChartMode,
    pub(crate) agent_resizable_state: Entity<ResizableState>,
    pub(crate) agent_scroll_handle: ScrollHandle,
    /// 智能跟随滚动（流式输出自动吸底；用户主动上滚立即暂停，滑回底部或点回底键恢复）
    pub(crate) agent_auto_follow: bool,
    pub(crate) agent_scroll_show_bottom_pill: bool,
    /// 指令舱上方悬浮回复框独立滚动句柄与智能吸底态
    pub(crate) hud_reply_scroll_handle: ScrollHandle,
    pub(crate) hud_reply_auto_follow: bool,
    /// 右侧「过程与产物」按 turn_id 记忆的当前查看步骤（`None` = 全过程时间线总览，`Some(idx)` = 单步精看）
    pub(crate) selected_artifact_step: HashMap<usize, Option<usize>>,
    pub(crate) ai_excluded_tables: HashSet<String>,
    pub(crate) agent_lens_search_input: Entity<InputState>,
    /// 当前视线聚焦列（供隐式指代与情境灵光胶囊使用）
    pub(crate) focused_sheet_column: Option<String>,
    /// 悬浮指令舱上方动态 AI 建议缓存（按库/舞台/表/列上下文键值索引）
    pub(crate) ai_suggestions_cache: HashMap<String, Vec<ContextualChip>>,
    pub(crate) ai_suggestions_loading_key: Option<String>,
    pub(crate) ai_suggestions_seq: u64,

    /// SQL 编辑器工作舱状态
    pub(crate) sql_pane_open: bool,
    pub(crate) last_sql_error: Option<String>,
    pub(crate) completion_items_shared: Arc<Mutex<Vec<SchemaCompletionItem>>>,

    /// 列头漏斗筛选浮窗状态 `(列名, 水平锚点 px)` + 输入框实体 + 错误提示
    pub(crate) open_filter_column: Option<(String, f32)>,
    pub(crate) column_filter_input: Entity<InputState>,
    pub(crate) filter_error_msg: Option<String>,

    /// 双击表头弹出的右侧列分布透视舱
    pub(crate) column_profile: Option<ColumnProfile>,
    pub(crate) profile_loading_col: Option<String>,
    pub(crate) profile_temporal_granularity: TemporalGranularity,

    /// 双击复制单元格微光反馈
    pub(crate) copied_flash_cell: Option<(usize, usize)>,
    pub(crate) copied_flash_seq: u64,

    /// 千万行 64 位双向虚拟表格状态（零 f32 精度溢出 + moka W-TinyLFU 缓存 + 无锁只读通道）
    pub(crate) col_widths: HashMap<String, f32>,
    pub(crate) resizing_col: Option<(String, f32, f32)>,
    pub(crate) selection_anchor: Option<(usize, usize)>,
    pub(crate) selection_focus: Option<(usize, usize)>,
    /// 点击行号列 / 表头高亮整行或整列（支持交叉十字焦点）
    pub(crate) highlighted_sheet_row: Option<u64>,
    pub(crate) highlighted_sheet_col: Option<usize>,
    /// 极光统一筛选与找列浮窗（由左上角 `#` 入口或 ⌘F 唤起，回车执行筛选后自动收起）
    pub(crate) column_spotlight_open: bool,
    pub(crate) column_spotlight_input: Entity<InputState>,
    pub(crate) sheet_search_open: bool,
    pub(crate) sheet_search_input: Entity<InputState>,
    /// 每次从关闭态唤起浮窗递增，用于驱动 120Hz 光学放大镜弹出动效
    pub(crate) spotlight_anim_epoch: u64,
    /// 流式全表筛选实时态与首行科幻光学放大镜动效
    pub(crate) live_filter: Option<LiveGlobalFilterState>,
    pub(crate) live_filter_task: Option<Task<()>>,
    pub(crate) live_filter_seq: u64,
    pub(crate) first_row_fx_epoch: u64,
    pub(crate) first_row_fx_active: bool,
    pub(crate) first_row_fx_task: Option<Task<()>>,
    pub(crate) sheet_viewport_top_row: u64,
    pub(crate) sheet_viewport_sub_px: f32,
    pub(crate) sheet_viewport_bounds: Arc<Mutex<Bounds<Pixels>>>,
    pub(crate) sheet_vtrack_bounds: Arc<Mutex<Bounds<Pixels>>>,
    pub(crate) sheet_vscroll_dragging: Option<f32>,
    pub(crate) sheet_h_scroll_handle: ScrollHandle,
    pub(crate) diff_scroll_handle: UniformListScrollHandle,
    pub(crate) diff_h_scroll_handle: ScrollHandle,
    /// 2D 瓦片缓存 `(row_block_idx, col_chunk_idx)` -> `rows × chunk_cols`（200 列宽表仅投影可视 24 列，16× 提速）
    pub(crate) sheet_tile_cache: Cache<(u64, usize), Arc<Vec<Vec<Option<String>>>>>,
    /// 单通道串行最新优先取数器状态（彻底根除多任务抢锁与 512 行断流卡死）
    pub(crate) sheet_fetch_in_flight: bool,
    pub(crate) sheet_desired_tiles: Vec<(u64, usize)>,
    pub(crate) sheet_cached_col_widths: Vec<f32>,
    pub(crate) sheet_cached_col_widths_epoch: u64,
    pub(crate) sheet_epoch: u64,
    pub(crate) sheet_fetch_cancel: CancellationToken,
    pub(crate) action_seq: u64,

    /// 偏好页分模块导航、滑块、本机字体选择器、涉密治理中心 v2 与智能助手专业控制面
    pub(crate) control_section: ControlSection,
    pub(crate) security_subtab: SecuritySubTab,
    pub(crate) asset_radar_items: Vec<AssetClassificationItem>,
    pub(crate) asset_radar_search_input: Entity<InputState>,
    pub(crate) airlock_sim_input: Entity<TextareaState>,
    pub(crate) airlock_sim_entities: Vec<(String, String)>,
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
    pub(crate) agent_model_menu_open: bool,
    pub(crate) secret_term_input: Entity<InputState>,
    pub(crate) memory_title_input: Entity<InputState>,
    pub(crate) memory_content_input: Entity<InputState>,
    pub(crate) skill_trigger_input: Entity<InputState>,
    pub(crate) skill_prompt_input: Entity<InputState>,

    /// M3：零向导导入暂存输入与导出选择浮窗状态
    pub(crate) import_table_name_input: Entity<InputState>,
    pub(crate) import_header_row_input: Entity<InputState>,
    pub(crate) import_merged_name_input: Entity<InputState>,
    pub(crate) import_new_schema_input: Entity<InputState>,
    pub(crate) import_schema_popover_open: bool,
    pub(crate) import_password_input: Entity<InputState>,
    pub(crate) import_remember_password: bool,
    pub(crate) import_inspect_scroll_handle: UniformListScrollHandle,
    pub(crate) import_inspect_h_scroll_handle: ScrollHandle,
    pub(crate) export_popover_open: bool,
    pub(crate) export_mask_secret: bool,
    pub(crate) sheet_export_full_table: bool,
    pub(crate) folio_export_popover_open: bool,
    pub(crate) folio_export_selected: HashSet<TableRef>,
    pub(crate) folio_export_format: ExportFormat,
    pub(crate) folio_export_excel_per_file: bool,
    pub(crate) folio_export_list_scroll_handle: UniformListScrollHandle,
    pub(crate) folio_export_search_input: Entity<InputState>,
    /// 对偶批量导出工作台实时预览状态（与批量导入严格对称）
    pub(crate) export_inspected_table: Option<TableRef>,
    pub(crate) export_inspect_page: Option<SheetPage>,
    pub(crate) export_inspect_scroll_handle: UniformListScrollHandle,
    pub(crate) export_inspect_h_scroll_handle: ScrollHandle,
    pub(crate) export_schema_filter: Option<(String, String)>,

    /// 动态 ASCII 锦鲤池塘引擎与独立渲染视图实体（30 FPS 仅刷新池塘实体，零外层工作区重绘）
    pub(crate) pond: Arc<Mutex<AsciiPondEngine>>,
    pub(crate) pond_view: Entity<AmbientPondView>,

    /// 全屏拖拽文件入场力场响应状态
    pub(crate) external_drag_hover: bool,

    /// 内存工作台非空关闭时的全屏暗场退场确认开关
    pub(crate) close_confirm_open: bool,
    pub(crate) allow_immediate_close: Arc<Mutex<bool>>,

    /// 底部常驻单行/多行自适应悬浮指令舱 + SQL/Python 双引擎编辑器实体
    pub(crate) omni_input: Entity<TextareaState>,
    pub(crate) code_chamber_mode: CodeChamberMode,
    pub(crate) sql_editor: Entity<EditorState>,
    pub(crate) python_editor: Entity<EditorState>,
    pub(crate) last_python_output: Option<PythonEditorRunResult>,
    pub(crate) python_running: bool,
    pub(crate) python_started_at: Option<Instant>,
    pub(crate) python_cancel_flag: Option<Arc<AtomicBool>>,
    pub(crate) status_toast: Option<String>,
    pub(crate) toast_seq: u64,

    /// 统一并发宪章 · 结构化 GPUI Task 槽位（覆盖或销毁即自动取消旧异步任务，零孤儿任务泄露）
    pub(crate) action_task: Option<Task<()>>,
    pub(crate) view_accel_task: Option<Task<()>>,
    pub(crate) sheet_tile_task: Option<Task<()>>,
    pub(crate) profile_task: Option<Task<()>>,
    pub(crate) export_task: Option<Task<()>>,
    pub(crate) agent_task: Option<Task<()>>,
    pub(crate) agent_snap_refresh_task: Option<Task<()>>,
    pub(crate) agent_stream_ticker_task: Option<Task<()>>,
    pub(crate) agent_turn_started_at: Option<Instant>,
    pub(crate) ai_suggestions_task: Option<Task<()>>,
    pub(crate) python_task: Option<Task<()>>,
    pub(crate) heavy_op_ticker_task: Option<Task<()>>,
    pub(crate) active_heavy_op: Option<ActiveHeavyOp>,
    pub(crate) heavy_op_seq: u64,
}

impl AurryWorkspace {
    pub fn new(
        kernel: KernelHandle,
        allow_immediate_close: Arc<Mutex<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = (*kernel.latest_snapshot()).clone();

        Self::sync_gpui_theme(&snapshot.settings, cx);

        let completion_items_shared = Arc::new(Mutex::new(snapshot.completions.clone()));

        let omni_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .submit_on_enter(true)
                .placeholder("输入指令、SQL，或敲 @ 引用表与字段…")
        });

        let column_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入包含词、>33 或 10..50")
        });
        let column_spotlight_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜列名、拼音首字母或列号（如 #120）…")
        });
        let sheet_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入关键词全表筛选，回车执行…")
        });

        let font_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索本机已安装字体名称…")
        });
        let folio_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("按表名或分区筛选…")
        });
        let folio_export_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("快速筛表名…")
        });

        let vault_label_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("备注名称（如：季度财务报表）")
        });
        let vault_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("输入常用解密密码")
        });
        let init_llm = snapshot.settings.llm_config.clone();
        let init_custom_name = init_llm
            .active_custom_endpoint()
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let llm_custom_name_input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder("自定义接口名称（如：公司内网 Qwen-72B）");
            st.set_value(init_custom_name, window, cx);
            st
        });
        let llm_base_url_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("https://api.deepseek.com/v1");
            st.set_value(init_llm.base_url.clone(), window, cx);
            st
        });
        let llm_model_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("deepseek-chat / deepseek-reasoner");
            st.set_value(init_llm.model.clone(), window, cx);
            st
        });
        let llm_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("输入新 API Key（留空保持现有密钥）")
        });
        let secret_term_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("添加专有涉密单位/项目代号（回车录入）")
        });
        let memory_title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("口径名称（如：有效订单）")
        });
        let memory_content_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("业务定义（如：pay_status=1 且排除测试门店）")
        });
        let skill_trigger_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("口令（如：/洗月报）")
        });
        let skill_prompt_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("复用指令模板（如：核查空值与重复并按街道汇总）")
        });
        let import_table_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入入库表名")
        });
        let import_header_row_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("1");
            st.set_value("1", window, cx);
            st
        });
        let import_merged_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入合并后的总表名")
        });
        let import_new_schema_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入新分区名（如：2026审计）")
        });
        let import_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("输入表格打开密码后回车")
        });

        let init_ui_sz = snapshot.settings.ui_font_size;
        let ui_font_slider = cx.new(|_| {
            SliderState::new()
                .min(11.0)
                .max(17.0)
                .step(0.5)
                .default_value(init_ui_sz)
        });

        let init_ed_sz = snapshot.settings.editor_font_size;
        let editor_font_slider = cx.new(|_| {
            SliderState::new()
                .min(11.0)
                .max(22.0)
                .step(0.5)
                .default_value(init_ed_sz)
        });

        let init_chat_sz = snapshot.settings.chat_font_size;
        let chat_font_slider = cx.new(|_| {
            SliderState::new()
                .min(12.0)
                .max(20.0)
                .step(0.5)
                .default_value(init_chat_sz)
        });

        let init_temp = init_llm.temperature.clamp(0.0, 1.2);
        let llm_temp_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.2)
                .step(0.05)
                .default_value(init_temp)
        });

        let llm_custom_prompt_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx)
                .placeholder("例如：所有金额保留两位小数并换算为万元，重点标出同比异常项");
            if !init_llm.custom_system_prompt.is_empty() {
                st.set_value(init_llm.custom_system_prompt.clone(), window, cx);
            }
            st
        });
        let intranet_cidr_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入内网网段（如：10.20.0.0/16）")
        });
        let agent_lens_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("表名或拼音首字母筛查视野…")
        });
        let asset_radar_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜表名、列名或拼音首字母…")
        });
        let airlock_sim_input = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("键入任意包含姓名、身份证、手机、银行卡或自定义密词的文本进行实时脱敏实测…");
            st.set_value(
                "请核查王建国（身份证 33010619850612341X，手机 13812345678，银行卡 6222021202001234567）在星海精密研究院的补贴发放记录。",
                window,
                cx,
            );
            st
        });
        let agent_resizable_state = cx.new(|_| ResizableState::default());

        let initial_sql = snapshot
            .sheet_page
            .as_ref()
            .map(|p| p.sql.clone())
            .unwrap_or_default();
        let comp_for_editor = completion_items_shared.clone();
        let sql_editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .auto_close(true)
                .smart_indent(true)
                .searchable(true);
            SqlLspCompletionProvider::attach(&mut st, comp_for_editor);
            if !initial_sql.is_empty() {
                st.set_value(initial_sql, window, cx);
            }
            st
        });

        let comp_for_py = completion_items_shared.clone();
        let python_editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .language("python")
                .line_number(true)
                .auto_close(true)
                .smart_indent(true)
                .searchable(true);
            PythonLspProvider::attach(&mut st, comp_for_py);
            st
        });

        // 实时 Ruff Python 3.13 语法解析红波浪线诊断（按键即检，亚毫秒零卡顿）
        cx.subscribe_in(
            &python_editor,
            window,
            |_this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    state.update(cx, |ed, cx| {
                        apply_ruff_python_diagnostics(ed, cx);
                    });
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &omni_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    let raw = state.read(cx).value().to_string();
                    let trimmed = raw.trim().to_string();
                    if !trimmed.is_empty() {
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                        this.handle_omni_submit(&trimmed, window, cx);
                    }
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &column_filter_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let expr = state.read(cx).value().to_string();
                    this.apply_open_column_filter(&expr, window, cx);
                }
                InputEvent::Change => {
                    this.filter_error_msg = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &column_spotlight_input,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let query = state.read(cx).value().to_string();
                    this.jump_to_first_matching_column(&query, cx);
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &sheet_search_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.apply_sheet_global_filter_now(window, cx);
                }
                InputEvent::Change => {
                    // 仅刷新输入态（不实时触发重筛，按回车后才执行并自动关闭）
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &font_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &folio_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &folio_export_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &secret_term_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let term = state.read(cx).value().trim().to_string();
                    if !term.is_empty() {
                        this.apply_action(
                            WorkbenchAction::AddCustomSecretTerm { term },
                            "用户",
                            window,
                            cx,
                        );
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                        this.show_ephemeral_toast("已加入自定义涉密词库", cx);
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_table_name_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = state.read(cx).value().trim().to_string();
                    if let Some(staged) = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .and_then(|s| {
                            s.inspected_table_id
                                .as_deref()
                                .and_then(|id| s.tables.iter().find(|t| t.id == id))
                                .or_else(|| s.tables.first())
                        })
                    {
                        if !val.is_empty() && val != staged.target_table_name {
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImport {
                                    id: staged.id.clone(),
                                    target_name: Some(val),
                                    target_schema: None,
                                    selected: None,
                                    header_row_idx: None,
                                },
                                "用户",
                                window,
                                cx,
                            );
                        } else if val.is_empty() {
                            let restore = staged.target_table_name.clone();
                            state.update(cx, |s, cx| s.set_value(restore, window, cx));
                        }
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_header_row_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let raw = state.read(cx).value().trim().to_string();
                    let Some(staged) = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .and_then(|s| {
                            s.inspected_table_id
                                .as_deref()
                                .and_then(|id| s.tables.iter().find(|t| t.id == id))
                                .or_else(|| s.tables.first())
                        })
                        .cloned()
                    else {
                        return;
                    };
                    if let Ok(one_based) = raw.parse::<usize>()
                        && one_based >= 1
                    {
                        let target_idx = one_based - 1;
                        if target_idx != staged.header_row_idx {
                            this.commit_active_import_name_edit(window, cx);
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImport {
                                    id: staged.id,
                                    target_name: None,
                                    target_schema: None,
                                    selected: None,
                                    header_row_idx: Some(target_idx),
                                },
                                "用户",
                                window,
                                cx,
                            );
                            return;
                        }
                    }
                    let canonical = format!("{}", staged.header_row_idx + 1);
                    if raw != canonical {
                        state.update(cx, |s, cx| s.set_value(canonical, window, cx));
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_merged_name_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = state.read(cx).value().to_string();
                    this.apply_action(
                        WorkbenchAction::SetImportOptions {
                            conflict_policy: None,
                            merge_into_single: None,
                            merged_table_name: Some(val),
                            add_source_column: None,
                        },
                        "用户",
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_new_schema_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = state.read(cx).value().trim().to_string();
                    if !raw.is_empty() {
                        let apply_all = this
                            .snapshot
                            .import_session
                            .as_ref()
                            .is_some_and(|s| s.merge_into_single);
                        this.apply_import_target_schema(raw, apply_all, window, cx);
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &import_password_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let pwd = state.read(cx).value().to_string();
                    if let Some(first_id) = this
                        .snapshot
                        .import_session
                        .as_ref()
                        .and_then(|s| s.locked_files.first())
                        .map(|l| l.id.clone())
                    {
                        let rem = this.import_remember_password;
                        this.apply_action(
                            WorkbenchAction::UnlockLockedImportFile {
                                locked_id: first_id,
                                password: pwd,
                                remember_in_vault: rem,
                            },
                            "用户",
                            window,
                            cx,
                        );
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &ui_font_slider,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                let val = match *event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                if (val - this.snapshot.settings.ui_font_size).abs() >= 0.1 {
                    this.apply_action(WorkbenchAction::SetUiFontSize(val), "用户", window, cx);
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &editor_font_slider,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                let val = match *event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                if (val - this.snapshot.settings.editor_font_size).abs() >= 0.1 {
                    this.apply_action(
                        WorkbenchAction::SetEditorFontSize(val),
                        "用户",
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &chat_font_slider,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                let val = match *event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                if (val - this.snapshot.settings.chat_font_size).abs() >= 0.1 {
                    this.apply_action(WorkbenchAction::SetChatFontSize(val), "用户", window, cx);
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &llm_temp_slider,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                let val = match *event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => {
                        (v.end() * 20.0).round() / 20.0
                    }
                };
                if (val - this.snapshot.settings.llm_config.temperature).abs() >= 0.01 {
                    let mut cfg = this.snapshot.settings.llm_config.clone();
                    cfg.temperature = val;
                    this.apply_action(
                        WorkbenchAction::UpdateLlmConfig {
                            config: cfg,
                            api_key: None,
                        },
                        "用户",
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &agent_lens_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &asset_radar_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &airlock_sim_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &intranet_cidr_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = state.read(cx).value().trim().to_string();
                    if !raw.is_empty() {
                        let mut cfg = this.snapshot.settings.llm_config.clone();
                        if !cfg.intranet_cidr_whitelist.contains(&raw) {
                            cfg.intranet_cidr_whitelist.push(raw);
                            this.apply_action(
                                WorkbenchAction::UpdateLlmConfig {
                                    config: cfg,
                                    api_key: None,
                                },
                                "用户",
                                window,
                                cx,
                            );
                        }
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        )
        .detach();

        // 动态 ASCII 池塘 30 FPS 实体隔离驱动器：
        // 仅推进并刷新独立 `pond_view` 实体，绝不触发 `AurryWorkspace` 全量重排（CPU 骤降 ~85%）
        let pond = Arc::new(Mutex::new(AsciiPondEngine::new()));
        let init_dark = snapshot.settings.theme == ThemePreference::ObsidianDark;
        let pond_view = cx.new(|_| AmbientPondView::new(pond.clone(), init_dark, 0.55));
        let pond_tick = pond.clone();
        let pond_view_weak = pond_view.downgrade();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let should_tick = this.read_with(cx, |this, _| this.should_render_pond());
                match should_tick {
                    Ok(true) => {
                        pond_tick.lock().step(0.033);
                        let _ = pond_view_weak.update(cx, |_, cx| cx.notify());
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
        .detach();

        let kernel_for_close = kernel.clone();
        let allow_flag = allow_immediate_close.clone();
        let entity_weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_win, cx| {
            // 铁律 1：关窗前先将活跃沉浸式对话排队写入 meta.sqlite（FIFO 先于 Shutdown 执行），再无锁判停 + 秒断算子
            if *allow_flag.lock() {
                if let Some(view) = entity_weak.upgrade() {
                    view.update(cx, |this, _| {
                        this.persist_active_agent_session();
                    });
                }
                kernel_for_close.shutdown_graceful();
                return true;
            }
            let needs_prompt = kernel_for_close.needs_memory_close_prompt();
            if !needs_prompt {
                if let Some(view) = entity_weak.upgrade() {
                    view.update(cx, |this, _| {
                        this.persist_active_agent_session();
                    });
                }
                kernel_for_close.shutdown_graceful();
                return true;
            }
            if let Some(view) = entity_weak.upgrade() {
                view.update(cx, |this, cx| {
                    this.persist_active_agent_session();
                    this.close_confirm_open = true;
                    cx.notify();
                });
            }
            false
        });

        let sheet_tile_cache: Cache<(u64, usize), Arc<Vec<Vec<Option<String>>>>> =
            Cache::builder().max_capacity(256).build();
        if let Some(ref page) = snapshot.sheet_page {
            crate::sheet_view::seed_initial_tiles_into_cache(&sheet_tile_cache, page);
        }

        let initial_base = match snapshot.stage {
            SpatialStage::Sheet if snapshot.sheet_page.is_some() => SpatialStage::Sheet,
            _ => SpatialStage::Folio,
        };

        let status_toast = snapshot
            .resume_fallback_notice
            .as_ref()
            .map(|(_, msg)| msg.clone());

        // 启动时从 meta.sqlite 恢复沉浸式业务对话（最新活跃会话原地续接，全部历史会话入悬浮清单，永不因关闭软件丢失！）
        let (
            init_uid,
            init_ws_key,
            init_ws_label,
            init_turns,
            init_state,
            init_archived,
            next_sid,
        ) = Self::load_persisted_agent_sessions_for_boot(&kernel, &snapshot.workspace_kind);
        let init_selected_turn = init_turns.len().checked_sub(1);

        Self {
            kernel,
            snapshot,
            focus_handle: cx.focus_handle(),
            selected_schema_filter: None,
            folio_list_scroll_handle: UniformListScrollHandle::new(),
            folio_search_input,
            db_menu_open: false,
            base_stage: initial_base,
            agent_runtime: Arc::new(AgentRuntime::new()),
            agent_session_state: init_state,
            active_agent_session_uid: init_uid,
            active_agent_session_ws_key: init_ws_key,
            active_agent_session_ws_label: init_ws_label,
            agent_turns: init_turns,
            agent_sessions: init_archived,
            next_agent_session_id: next_sid,
            agent_session_menu_open: false,
            selected_agent_turn: init_selected_turn,
            agent_streaming_cancel: None,
            agent_floating_bubble_open: false,
            agent_thinking_expanded: HashSet::new(),
            agent_right_tab: AgentRightTab::ContextLens,
            agent_right_pane_open: true,
            agent_chart_mode: ArtifactChartMode::Auto,
            agent_resizable_state,
            agent_scroll_handle: ScrollHandle::new(),
            agent_auto_follow: true,
            agent_scroll_show_bottom_pill: false,
            hud_reply_scroll_handle: ScrollHandle::new(),
            hud_reply_auto_follow: true,
            selected_artifact_step: HashMap::new(),
            ai_excluded_tables: HashSet::new(),
            agent_lens_search_input,
            focused_sheet_column: None,
            ai_suggestions_cache: HashMap::new(),
            ai_suggestions_loading_key: None,
            ai_suggestions_seq: 0,
            sql_pane_open: false,
            last_sql_error: None,
            completion_items_shared,
            open_filter_column: None,
            column_filter_input,
            filter_error_msg: None,
            column_profile: None,
            profile_loading_col: None,
            profile_temporal_granularity: TemporalGranularity::Auto,
            copied_flash_cell: None,
            copied_flash_seq: 0,
            col_widths: HashMap::new(),
            resizing_col: None,
            selection_anchor: None,
            selection_focus: None,
            highlighted_sheet_row: None,
            highlighted_sheet_col: None,
            column_spotlight_open: false,
            column_spotlight_input,
            sheet_search_open: false,
            sheet_search_input,
            spotlight_anim_epoch: 0,
            live_filter: None,
            live_filter_task: None,
            live_filter_seq: 0,
            first_row_fx_epoch: 0,
            first_row_fx_active: false,
            first_row_fx_task: None,
            sheet_viewport_top_row: 0,
            sheet_viewport_sub_px: 0.0,
            sheet_viewport_bounds: Arc::new(Mutex::new(Bounds::default())),
            sheet_vtrack_bounds: Arc::new(Mutex::new(Bounds::default())),
            sheet_vscroll_dragging: None,
            sheet_h_scroll_handle: ScrollHandle::new(),
            diff_scroll_handle: UniformListScrollHandle::new(),
            diff_h_scroll_handle: ScrollHandle::new(),
            sheet_tile_cache,
            sheet_fetch_in_flight: false,
            sheet_desired_tiles: Vec::new(),
            sheet_cached_col_widths: Vec::new(),
            sheet_cached_col_widths_epoch: 0,
            sheet_epoch: 1,
            sheet_fetch_cancel: CancellationToken::new(),
            action_seq: 0,
            control_section: ControlSection::General,
            security_subtab: SecuritySubTab::Overview,
            asset_radar_items: Vec::new(),
            asset_radar_search_input,
            airlock_sim_input,
            airlock_sim_entities: Vec::new(),
            selected_audit_log_id: None,
            session_airlock_diffs: Vec::new(),
            ui_font_slider,
            editor_font_slider,
            chat_font_slider,
            llm_temp_slider,
            llm_custom_prompt_input,
            intranet_cidr_input,
            font_search_input,
            font_picker_open: false,
            vault_label_input,
            vault_password_input,
            llm_custom_name_input,
            llm_base_url_input,
            llm_model_input,
            llm_api_key_input,
            llm_test_status: None,
            llm_probe_report: None,
            llm_testing: false,
            agent_model_menu_open: false,
            secret_term_input,
            memory_title_input,
            memory_content_input,
            skill_trigger_input,
            skill_prompt_input,
            import_table_name_input,
            import_header_row_input,
            import_merged_name_input,
            import_new_schema_input,
            import_schema_popover_open: false,
            import_password_input,
            import_remember_password: true,
            import_inspect_scroll_handle: UniformListScrollHandle::new(),
            import_inspect_h_scroll_handle: ScrollHandle::new(),
            export_popover_open: false,
            export_mask_secret: false,
            sheet_export_full_table: false,
            folio_export_popover_open: false,
            folio_export_selected: HashSet::new(),
            folio_export_format: ExportFormat::Xlsx,
            folio_export_excel_per_file: false,
            folio_export_list_scroll_handle: UniformListScrollHandle::new(),
            folio_export_search_input,
            export_inspected_table: None,
            export_inspect_page: None,
            export_inspect_scroll_handle: UniformListScrollHandle::new(),
            export_inspect_h_scroll_handle: ScrollHandle::new(),
            export_schema_filter: None,
            pond,
            pond_view,
            external_drag_hover: false,
            close_confirm_open: false,
            allow_immediate_close,
            omni_input,
            code_chamber_mode: CodeChamberMode::Sql,
            sql_editor,
            python_editor,
            last_python_output: None,
            python_running: false,
            python_started_at: None,
            python_cancel_flag: None,
            status_toast,
            toast_seq: 0,
            action_task: None,
            view_accel_task: None,
            sheet_tile_task: None,
            profile_task: None,
            export_task: None,
            agent_task: None,
            agent_snap_refresh_task: None,
            agent_stream_ticker_task: None,
            agent_turn_started_at: None,
            ai_suggestions_task: None,
            python_task: None,
            heavy_op_ticker_task: None,
            active_heavy_op: None,
            heavy_op_seq: 0,
        }
    }

    pub(crate) fn begin_heavy_op(
        &mut self,
        label: impl Into<String>,
        kind: HeavyOpKind,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.heavy_op_seq = self.heavy_op_seq.wrapping_add(1);
        let op_id = self.heavy_op_seq;
        self.active_heavy_op = Some(ActiveHeavyOp {
            id: op_id,
            label: label.into(),
            started_at: Instant::now(),
            kind,
        });
        // 仅在有重型计算/导出运行时每 250ms 刷新一次耗时；
        // Write 类任务同时以 `kernel.has_pending_write_jobs()` 为单一事实来源自动核销，杜绝 SQL 已结束但右上角继续计时的泄露
        self.heavy_op_ticker_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let Some(op) = this.active_heavy_op.as_ref() else {
                            return false;
                        };
                        if op.id != op_id {
                            return false;
                        }
                        if op.kind == HeavyOpKind::Write
                            && !this.kernel.has_pending_write_jobs()
                            && op.started_at.elapsed() >= Duration::from_millis(250)
                        {
                            this.active_heavy_op = None;
                            this.heavy_op_ticker_task = None;
                            cx.notify();
                            return false;
                        }
                        if op.kind == HeavyOpKind::Python && !this.python_running {
                            this.active_heavy_op = None;
                            this.heavy_op_ticker_task = None;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
        cx.notify();
        op_id
    }

    pub(crate) fn end_heavy_op(&mut self, op_id: u64, cx: &mut Context<Self>) {
        if self.active_heavy_op.as_ref().is_some_and(|op| op.id == op_id) {
            self.active_heavy_op = None;
            self.heavy_op_ticker_task = None;
            cx.notify();
        }
    }

    /// 顶栏「停止」按钮：一键跨线程物理中断当前运行中的 DuckDB 导出、Python 剧本或重型建表/SQL 算子
    pub(crate) fn cancel_active_heavy_op(&mut self, cx: &mut Context<Self>) {
        if let Some(op) = self.active_heavy_op.take() {
            self.heavy_op_ticker_task = None;
            match op.kind {
                HeavyOpKind::Export => {
                    self.kernel.interrupt_export();
                    self.export_task = None;
                }
                HeavyOpKind::Write => {
                    if let Some(ref flag) = self.python_cancel_flag {
                        flag.store(true, Ordering::Relaxed);
                    }
                    self.kernel.interrupt_write();
                    self.kernel.interrupt_agent();
                    self.kernel.interrupt_ui();
                    self.action_task = None;
                }
                HeavyOpKind::Python => {
                    if let Some(ref flag) = self.python_cancel_flag {
                        flag.store(true, Ordering::Relaxed);
                    }
                    self.kernel.interrupt_write();
                    self.kernel.interrupt_agent();
                    self.kernel.interrupt_ui();
                }
            }
            self.show_ephemeral_toast(format!("已发送中断信号，正在停止「{}」…", op.label), cx);
            cx.notify();
            return;
        }
        // 兜底：若底层引擎仍有在途写算子（如 AI 助手正在建大表），同样支持一键物理秒断
        if self.kernel.has_pending_write_jobs() {
            self.kernel.interrupt_write();
            self.kernel.interrupt_agent();
            self.kernel.interrupt_ui();
            self.show_ephemeral_toast("已发送中断信号，正在停止底层 DuckDB 计算…", cx);
            cx.notify();
        }
    }

    pub(crate) fn should_render_pond(&self) -> bool {
        if !self.snapshot.settings.ambient_pond_enabled || self.close_confirm_open {
            return false;
        }
        match self.snapshot.stage {
            SpatialStage::Folio | SpatialStage::AgentSpace | SpatialStage::Control => true,
            SpatialStage::ImportStaging => self
                .snapshot
                .import_session
                .as_ref()
                .is_none_or(|s| s.tables.is_empty()),
            SpatialStage::ExportStaging | SpatialStage::Sheet => false,
        }
    }

    /// 获取可安全返回的业务基准舞台（支持 Folio / Sheet / ImportStaging / ExportStaging，彻底杜绝来回卡死）
    pub(crate) fn safe_base_stage(&self) -> SpatialStage {
        match self.base_stage {
            SpatialStage::ImportStaging if self.snapshot.import_session.is_some() => {
                SpatialStage::ImportStaging
            }
            SpatialStage::ExportStaging if !self.snapshot.folio_cards.is_empty() => {
                SpatialStage::ExportStaging
            }
            SpatialStage::Sheet if self.snapshot.sheet_page.is_some() => SpatialStage::Sheet,
            _ => SpatialStage::Folio,
        }
    }

    /// 将当前主题、界面字号、SQL 编辑器自定义字体（默认内嵌 Cascadia Mono）与字号实时投影至 `gpui-component`
    pub(crate) fn sync_gpui_theme(settings: &AppSettings, cx: &mut App) {
        let mode = match settings.theme {
            ThemePreference::PaperLight => ThemeMode::Light,
            ThemePreference::ObsidianDark => ThemeMode::Dark,
        };
        let pal = InkPalette::for_theme(settings.theme);
        let ts = TypeScale::from_sizes(settings.ui_font_size, settings.editor_font_size);
        let editor_font = resolve_editor_font_family(&settings.editor_font_family);

        Theme::change(mode, None, cx);
        Theme::update(cx, |theme| {
            theme.font_size = ts.body;
            theme.mono_font_size = ts.code;
            theme.mono_font_family = editor_font;
            theme.radius = px(8.0);
            theme.radius_lg = px(12.0);
            theme.focus_ring = false;

            theme.colors.title_bar = pal.surface;
            theme.colors.title_bar_border = pal.border;
            theme.colors.background = pal.surface;
            theme.colors.foreground = pal.ink_primary;
            theme.colors.muted = pal.surface_subtle;
            theme.colors.muted_foreground = pal.ink_muted;
            theme.colors.border = pal.border;
            theme.colors.input = pal.border_strong;
            theme.colors.ring = pal.accent;
            theme.colors.caret = pal.accent;
            theme.colors.selection = pal.accent_soft;

            theme.colors.primary = pal.accent;
            theme.colors.primary_hover = pal.accent;
            theme.colors.primary_active = pal.accent;
            theme.colors.primary_foreground = pal.accent_fg;

            theme.colors.secondary = pal.surface_subtle;
            theme.colors.secondary_hover = pal.surface_hover;
            theme.colors.secondary_foreground = pal.ink_primary;

            theme.colors.accent = pal.accent_soft;
            theme.colors.accent_foreground = pal.accent;

            theme.colors.popover = pal.surface_elevated;
            theme.colors.popover_foreground = pal.ink_primary;

            theme.colors.list = pal.surface_elevated;
            theme.colors.list_hover = pal.accent_soft;
            theme.colors.list_active = pal.accent_soft;
            theme.colors.list_active_border = pal.accent_border;
            theme.colors.list_even = pal.surface_subtle;

            theme.colors.scrollbar = pal.surface_subtle;
            theme.colors.scrollbar_thumb = pal.ink_faint;
            theme.colors.scrollbar_thumb_hover = pal.ink_muted;

            theme.colors.slider_bar = pal.accent;
            theme.colors.slider_thumb = pal.ink_primary;

            theme.colors.chart_1 = pal.accent;
            theme.colors.chart_2 = pal.pulse;
            theme.colors.chart_3 = pal.jade_ok;
            theme.colors.chart_4 = pal.amber_warn;
            theme.colors.chart_5 = pal.cinnabar_danger;
            theme.colors.chart_grid = pal.hairline;

            theme.colors.danger = pal.cinnabar_danger;
            theme.colors.danger_foreground = pal.cinnabar_fg;
            theme.colors.warning = pal.amber_warn;
            theme.colors.success = pal.jade_ok;
            theme.colors.success_foreground = pal.jade_fg;
        });
    }

    pub(crate) fn show_ephemeral_toast(
        &mut self,
        msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.status_toast = Some(msg.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2400))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_seq == seq {
                    this.status_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn flash_copied_cell(
        &mut self,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        self.copied_flash_seq = self.copied_flash_seq.wrapping_add(1);
        let seq = self.copied_flash_seq;
        self.copied_flash_cell = Some((row, col));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.copied_flash_seq == seq {
                    this.copied_flash_cell = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 纯 UI 导航与外观偏好 0ms 乐观快路（严格遵守统一并发宪章）：
    /// - 本地 UI 状态立即生效 + 原子更新 `KernelHandle::latest_snapshot`；
    /// - 持久化异步 `fire_and_forget` 入队 `KernelActor`，既不覆盖 `action_task` 槽位（不打断在途 SQL 回调/计时核销），
    ///   也不被后台重 SQL 队头阻塞（「返回工作台 / 设置 / 字号 / 思考深度」永远 0ms 秒响）。
    fn try_apply_optimistic_ui_action(
        &mut self,
        action: &WorkbenchAction,
        actor: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut theme_dirty = false;
        let mut clears_ai_suggest = false;
        let mut triggers_ai_suggest = false;

        match action {
            WorkbenchAction::SwitchStage(next_stage) => {
                self.snapshot.stage = next_stage.clone();
                if matches!(
                    next_stage,
                    SpatialStage::Folio
                        | SpatialStage::Sheet
                        | SpatialStage::ImportStaging
                        | SpatialStage::ExportStaging
                ) {
                    self.base_stage = next_stage.clone();
                }
                self.db_menu_open = false;
                self.export_popover_open = false;
                self.folio_export_popover_open = false;
                self.import_schema_popover_open = false;
                let st_clone = next_stage.clone();
                self.kernel.patch_latest_snapshot(move |s| {
                    s.stage = st_clone.clone();
                });
            }
            WorkbenchAction::SetTheme(t) => {
                self.snapshot.settings.theme = *t;
                theme_dirty = true;
                let t_val = *t;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.theme = t_val;
                });
            }
            WorkbenchAction::SetFontScale(sc) => {
                self.snapshot.settings.font_scale = *sc;
                self.snapshot.settings.ui_font_size = match sc {
                    aurry_proto::FontScale::Standard => 13.0,
                    aurry_proto::FontScale::Relaxed => 14.5,
                };
                theme_dirty = true;
                let sc_val = *sc;
                let sz_val = self.snapshot.settings.ui_font_size;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.font_scale = sc_val;
                    s.settings.ui_font_size = sz_val;
                });
            }
            WorkbenchAction::SetUiFontSize(sz) => {
                let clamped = sz.clamp(11.0, 17.0);
                self.snapshot.settings.ui_font_size = clamped;
                theme_dirty = true;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.ui_font_size = clamped;
                });
            }
            WorkbenchAction::SetEditorFontFamily(fam) => {
                let trimmed = fam.trim();
                if !trimmed.is_empty() {
                    let owned = trimmed.to_string();
                    self.snapshot.settings.editor_font_family = owned.clone();
                    theme_dirty = true;
                    self.kernel.patch_latest_snapshot(move |s| {
                        s.settings.editor_font_family = owned.clone();
                    });
                }
            }
            WorkbenchAction::SetEditorFontSize(sz) => {
                let clamped = sz.clamp(11.0, 22.0);
                self.snapshot.settings.editor_font_size = clamped;
                theme_dirty = true;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.editor_font_size = clamped;
                });
            }
            WorkbenchAction::SetChatFontSize(sz) => {
                let clamped = sz.clamp(12.0, 20.0);
                self.snapshot.settings.chat_font_size = clamped;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.chat_font_size = clamped;
                });
            }
            WorkbenchAction::SetAmbientPondEnabled(on) => {
                let v = *on;
                self.snapshot.settings.ambient_pond_enabled = v;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.ambient_pond_enabled = v;
                });
            }
            WorkbenchAction::SetFolioViewMode(mode) => {
                let m = *mode;
                self.snapshot.settings.folio_view_mode = m;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.folio_view_mode = m;
                });
            }
            WorkbenchAction::SetSecurityPosture(posture) => {
                let p = *posture;
                self.snapshot.settings.security_posture = p;
                clears_ai_suggest = true;
                triggers_ai_suggest = true;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.security_posture = p;
                });
            }
            WorkbenchAction::UpdateLlmConfig {
                config,
                api_key: None,
            } if config.active_keychain_key()
                == self.snapshot.settings.llm_config.active_keychain_key() =>
            {
                let cfg_clone = config.clone();
                self.snapshot.settings.llm_config = cfg_clone.clone();
                clears_ai_suggest = true;
                triggers_ai_suggest = true;
                self.kernel.patch_latest_snapshot(move |s| {
                    s.settings.llm_config = cfg_clone.clone();
                });
            }
            _ => return false,
        }

        if theme_dirty {
            Self::sync_gpui_theme(&self.snapshot.settings, cx);
        }
        if clears_ai_suggest {
            self.ai_suggestions_cache.clear();
            self.ai_suggestions_loading_key = None;
        }

        let action_owned = action.clone();
        let actor_owned = actor.to_string();
        let refresh_meta = matches!(action, WorkbenchAction::UpdateLlmConfig { .. });
        self.kernel.fire_and_forget(
            move |k| {
                let _ = k.dispatch(action_owned, &actor_owned);
            },
            refresh_meta,
        );

        if triggers_ai_suggest {
            self.request_ai_suggestions(false, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn apply_action(
        &mut self,
        action: WorkbenchAction,
        actor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_apply_optimistic_ui_action(&action, actor, cx) {
            return;
        }

        // 若本地 Python 剧本正在运行中，阻止中途切换数据库（避免半截脚本写入到新库或排队卡住），明确提示先点「停止」
        if self.python_running
            && matches!(
                action,
                WorkbenchAction::OpenMemoryWorkspace
                    | WorkbenchAction::OpenUserDatabase { .. }
                    | WorkbenchAction::SaveMemoryToUserDatabase { .. }
            )
        {
            self.show_ephemeral_toast(
                "Python 剧本正在运行中，请先点击右上角「停止」后再切换数据库",
                cx,
            );
            return;
        }

        let is_adopt_global = matches!(action, WorkbenchAction::AdoptGlobalTableFilterResult { .. });
        let resets_scroll = matches!(
            action,
            WorkbenchAction::FocusTable { .. }
                | WorkbenchAction::ExecuteSheetSql { .. }
                | WorkbenchAction::SortByColumn { .. }
                | WorkbenchAction::ToggleColumnSort { .. }
                | WorkbenchAction::SetColumnFilter { .. }
                | WorkbenchAction::SetGlobalTableFilter { .. }
                | WorkbenchAction::ClearColumnFilters
                | WorkbenchAction::ResetSheetToBaseTable
                | WorkbenchAction::CommitPendingMutation
                | WorkbenchAction::MaterializePendingMutationAsTable { .. }
                | WorkbenchAction::UndoLastMutation
        );
        let clears_profile = matches!(
            action,
            WorkbenchAction::FocusTable { .. }
                | WorkbenchAction::ExecuteSheetSql { .. }
                | WorkbenchAction::OpenMemoryWorkspace
                | WorkbenchAction::OpenUserDatabase { .. }
        );
        if !is_adopt_global && (resets_scroll || clears_profile) {
            self.cancel_live_global_filter(cx);
        }
        let clears_ai_suggest_cache = matches!(
            action,
            WorkbenchAction::OpenMemoryWorkspace
                | WorkbenchAction::OpenUserDatabase { .. }
                | WorkbenchAction::CommitImportSession
                | WorkbenchAction::SeedSampleAuditWorkspace
                | WorkbenchAction::UpdateLlmConfig { .. }
                | WorkbenchAction::SetSecurityPosture(_)
                | WorkbenchAction::AddWorkspaceMemory { .. }
                | WorkbenchAction::RemoveWorkspaceMemory { .. }
        );
        let triggers_ai_suggest = matches!(
            action,
            WorkbenchAction::FocusTable { .. }
                | WorkbenchAction::OpenUserDatabase { .. }
                | WorkbenchAction::CommitImportSession
                | WorkbenchAction::SeedSampleAuditWorkspace
                | WorkbenchAction::UpdateLlmConfig { .. }
                | WorkbenchAction::SetSecurityPosture(_)
        );
        let updates_completions = !matches!(
            action,
            WorkbenchAction::SetFolioViewMode(_)
                | WorkbenchAction::SwitchStage(_)
                | WorkbenchAction::SetTheme(_)
                | WorkbenchAction::SetFontScale(_)
                | WorkbenchAction::SetUiFontSize(_)
                | WorkbenchAction::SetEditorFontFamily(_)
                | WorkbenchAction::SetEditorFontSize(_)
                | WorkbenchAction::SetAmbientPondEnabled(_)
                | WorkbenchAction::ToggleColumnSort { .. }
                | WorkbenchAction::SortByColumn { .. }
                | WorkbenchAction::SetColumnFilter { .. }
                | WorkbenchAction::SetGlobalTableFilter { .. }
                | WorkbenchAction::AdoptGlobalTableFilterResult { .. }
                | WorkbenchAction::ClearColumnFilters
                | WorkbenchAction::FocusTable { .. }
        );

        let heavy_label: Option<&'static str> = match &action {
            WorkbenchAction::ExecuteSheetSql { sql, .. } => {
                let up = sql.trim_start().to_ascii_uppercase();
                if up.starts_with("CREATE ") {
                    Some("正在物化建表…")
                } else {
                    Some("正在执行 SQL…")
                }
            }
            WorkbenchAction::SortByColumn { .. } | WorkbenchAction::ToggleColumnSort { .. } => {
                Some("正在排序…")
            }
            WorkbenchAction::SetColumnFilter { .. } => Some("正在筛选…"),
            WorkbenchAction::SetGlobalTableFilter { .. } => Some("正在全表过滤…"),
            WorkbenchAction::OpenUserDatabase { .. } => Some("正在打开数据库…"),
            WorkbenchAction::OpenMemoryWorkspace => Some("正在切换内存库…"),
            WorkbenchAction::SaveMemoryToUserDatabase { .. } => Some("正在转存数据库…"),
            WorkbenchAction::AttachExternalDatabase { .. } => Some("正在挂载外部库…"),
            WorkbenchAction::CommitPendingMutation => Some("正在提交修改…"),
            WorkbenchAction::MaterializePendingMutationAsTable { .. } => Some("正在另存为新表…"),
            WorkbenchAction::UndoLastMutation => Some("正在撤回修改…"),
            WorkbenchAction::CommitImportSession => Some("正在写入数据表…"),
            WorkbenchAction::StageImportFiles { .. } => Some("正在解析导入文件…"),
            WorkbenchAction::PromoteShadowTable { .. } => Some("正在转正影子表…"),
            WorkbenchAction::SeedSampleAuditWorkspace => Some("正在生成示例库…"),
            _ => None,
        };

        self.action_seq = self.action_seq.wrapping_add(1);
        let seq = self.action_seq;
        let heavy_op_id = heavy_label.map(|lbl| self.begin_heavy_op(lbl, HeavyOpKind::Write, cx));

        // 统一并发宪章铁律 1 & 2：全部 Action 一律异步发往单写者 KernelActor，UI 主线程 0 阻塞锁！
        let kernel = self.kernel.clone();
        let actor_owned = actor.to_string();
        self.action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = kernel.dispatch_and_snapshot(action, actor_owned).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(op_id) = heavy_op_id {
                    this.end_heavy_op(op_id, cx);
                }
                if this.action_seq != seq {
                    return;
                }
                this.finish_apply_action(
                    res.map(|(snap, _pool)| snap),
                    resets_scroll,
                    is_adopt_global,
                    clears_profile,
                    clears_ai_suggest_cache,
                    triggers_ai_suggest,
                    updates_completions,
                    window,
                    cx,
                );
            });
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_apply_action(
        &mut self,
        res: anyhow::Result<WorkbenchSnapshot>,
        resets_scroll: bool,
        is_adopt_global: bool,
        clears_profile: bool,
        clears_ai_suggest_cache: bool,
        triggers_ai_suggest: bool,
        updates_completions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match res {
            Ok(next_snap) => {
                let theme_dirty = next_snap.settings.theme != self.snapshot.settings.theme
                    || (next_snap.settings.ui_font_size - self.snapshot.settings.ui_font_size)
                        .abs()
                        > 0.05
                    || (next_snap.settings.editor_font_size
                        - self.snapshot.settings.editor_font_size)
                        .abs()
                        > 0.05
                    || next_snap.settings.editor_font_family
                        != self.snapshot.settings.editor_font_family;
                if theme_dirty {
                    Self::sync_gpui_theme(&next_snap.settings, cx);
                }

                // 当进入真实业务舞台（Folio / Sheet / ImportStaging / ExportStaging）时刷新返回基准页
                if matches!(
                    next_snap.stage,
                    SpatialStage::Folio
                        | SpatialStage::Sheet
                        | SpatialStage::ImportStaging
                        | SpatialStage::ExportStaging
                ) {
                    self.base_stage = next_snap.stage.clone();
                }

                if updates_completions {
                    *self.completion_items_shared.lock() = next_snap.completions.clone();
                }

                if clears_profile {
                    self.column_profile = None;
                    self.profile_loading_col = None;
                    self.profile_temporal_granularity = TemporalGranularity::Auto;
                    self.open_filter_column = None;
                    self.sheet_export_full_table = false;
                    self.focused_sheet_column = None;
                    self.sheet_search_open = false;
                    self.sheet_search_input
                        .update(cx, |inp, cx| inp.set_value("", window, cx));
                }

                if resets_scroll {
                    self.reset_sheet_viewport(next_snap.sheet_page.as_ref(), cx);
                } else if is_adopt_global {
                    // 零闪烁无缝接管：将已流式扫出的首屏命中行写入瓦片缓存并移除流式覆盖层，保留当前滚动位零跳动
                    self.adopt_live_filter_into_sheet_cache(next_snap.sheet_page.as_ref());
                }

                if let Some(ref preview) = next_snap.pending_mutation {
                    let sql_copy = preview.sql.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(sql_copy, window, cx);
                        clear_duckdb_diagnostics(ed, cx);
                    });
                } else if resets_scroll
                    && let Some(ref page) = next_snap.sheet_page
                {
                    let sql_copy = page.sql.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(sql_copy, window, cx);
                        clear_duckdb_diagnostics(ed, cx);
                    });
                }

                self.last_sql_error = None;
                self.snapshot = next_snap;
                self.db_menu_open = false;
                self.export_popover_open = false;
                self.folio_export_popover_open = false;
                self.import_schema_popover_open = false;
                self.sync_import_inputs_from_snapshot(window, cx);
                if clears_ai_suggest_cache {
                    self.ai_suggestions_cache.clear();
                    self.ai_suggestions_loading_key = None;
                }
                if triggers_ai_suggest {
                    self.request_ai_suggestions(false, cx);
                }
                cx.notify();
            }
            Err(err) => {
                let msg = format!("{}", err);
                if self.sql_pane_open {
                    self.last_sql_error = Some(msg.clone());
                    let err_for_diag = msg.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        apply_duckdb_diagnostic(ed, &err_for_diag, cx);
                    });
                }
                self.show_ephemeral_toast(format!("执行受阻：{}", msg), cx);
            }
        }
    }

    pub(crate) fn sync_import_inputs_from_snapshot(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref session) = self.snapshot.import_session else {
            return;
        };
        let active_staged = session
            .inspected_table_id
            .as_deref()
            .and_then(|id| session.tables.iter().find(|t| t.id == id))
            .or_else(|| session.tables.first());
        if let Some(staged) = active_staged {
            let cur_val = self.import_table_name_input.read(cx).value().to_string();
            if cur_val != staged.target_table_name {
                let target_nm = staged.target_table_name.clone();
                self.import_table_name_input
                    .update(cx, |s, cx| s.set_value(target_nm, window, cx));
            }
            let expected_hdr = format!("{}", staged.header_row_idx + 1);
            let cur_hdr = self.import_header_row_input.read(cx).value().to_string();
            if cur_hdr != expected_hdr {
                self.import_header_row_input
                    .update(cx, |s, cx| s.set_value(expected_hdr, window, cx));
            }
        }
        let cur_merged = self.import_merged_name_input.read(cx).value().to_string();
        if cur_merged != session.merged_table_name {
            let m_nm = session.merged_table_name.clone();
            self.import_merged_name_input
                .update(cx, |s, cx| s.set_value(m_nm, window, cx));
        }
    }

    /// 提交当前正在编辑的目标表名、表头行号与合并表名，确保切换或点「导入」前最新配置已写入内核
    pub(crate) fn commit_active_import_name_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.snapshot.import_session.clone() else {
            return;
        };
        let active_staged = session
            .inspected_table_id
            .as_deref()
            .and_then(|id| session.tables.iter().find(|t| t.id == id))
            .or_else(|| session.tables.first())
            .cloned();
        if let Some(staged) = active_staged {
            let edited_name = self
                .import_table_name_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            let name_opt = if !edited_name.is_empty() && edited_name != staged.target_table_name {
                Some(edited_name)
            } else {
                None
            };
            let hdr_opt = if staged.supports_header_adjust {
                self.import_header_row_input
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .map(|n| n - 1)
                    .filter(|&idx| idx != staged.header_row_idx)
            } else {
                None
            };
            if name_opt.is_some() || hdr_opt.is_some() {
                let id = staged.id;
                self.kernel.fire_and_forget(
                    move |k| {
                        let _ = k.dispatch(
                            WorkbenchAction::UpdateStagedImport {
                                id,
                                target_name: name_opt,
                                target_schema: None,
                                selected: None,
                                header_row_idx: hdr_opt,
                            },
                            "用户",
                        );
                    },
                    false,
                );
            }
        }
        if session.merge_into_single {
            let edited_merge = self
                .import_merged_name_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if !edited_merge.is_empty() && edited_merge != session.merged_table_name {
                self.kernel.fire_and_forget(
                    move |k| {
                        let _ = k.dispatch(
                            WorkbenchAction::SetImportOptions {
                                conflict_policy: None,
                                merge_into_single: None,
                                merged_table_name: Some(edited_merge),
                                add_source_column: None,
                            },
                            "用户",
                        );
                    },
                    false,
                );
            }
        }
        let _ = window;
    }

    /// 在导入预演中设置当前表或全部表的目标 Schema（支持尚不存在的新分区，确认入库时自动建区）
    pub(crate) fn apply_import_target_schema(
        &mut self,
        schema_name: String,
        apply_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = schema_name.trim().to_string();
        let target_sc = if trimmed.is_empty() || trimmed == "默认分区" {
            "main".to_string()
        } else {
            trimmed
        };
        let display_sc = if target_sc == "main" {
            "默认分区".to_string()
        } else {
            target_sc.clone()
        };
        self.commit_active_import_name_edit(window, cx);
        if apply_all {
            self.apply_action(
                WorkbenchAction::SetAllStagedImportSchema {
                    target_schema: target_sc,
                },
                "用户",
                window,
                cx,
            );
            self.show_ephemeral_toast(
                format!("已将全部待导入表的目标分区设为「{}」", display_sc),
                cx,
            );
        } else if let Some(staged_id) = self
            .snapshot
            .import_session
            .as_ref()
            .and_then(|s| {
                s.inspected_table_id
                    .clone()
                    .or_else(|| s.tables.first().map(|t| t.id.clone()))
            })
        {
            self.apply_action(
                WorkbenchAction::UpdateStagedImport {
                    id: staged_id,
                    target_name: None,
                    target_schema: Some(target_sc),
                    selected: None,
                    header_row_idx: None,
                },
                "用户",
                window,
                cx,
            );
            self.show_ephemeral_toast(format!("目标分区已设为「{}」", display_sc), cx);
        }
    }

    /// 进入对偶全屏「批量导出预演台」（与批量导入工作台严格镜像：百表虚拟清单 + 实时脱敏表预览）
    pub(crate) fn open_export_staging_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.folio_cards.is_empty() {
            self.show_ephemeral_toast("当前库暂无可导出的数据表", cx);
            return;
        }
        self.db_menu_open = false;
        self.export_popover_open = false;
        self.folio_export_popover_open = false;
        self.open_filter_column = None;
        self.export_schema_filter = self.selected_schema_filter.clone();

        let valid_refs: HashSet<TableRef> = self
            .snapshot
            .folio_cards
            .iter()
            .map(|c| c.table_ref.clone())
            .collect();
        self.folio_export_selected
            .retain(|t| valid_refs.contains(t));
        if self.folio_export_selected.is_empty() {
            for card in &self.snapshot.folio_cards {
                let matches_filter = match &self.export_schema_filter {
                    None => true,
                    Some((cat, sc)) => {
                        &card.table_ref.catalog == cat && &card.table_ref.schema == sc
                    }
                };
                if matches_filter {
                    self.folio_export_selected.insert(card.table_ref.clone());
                }
            }
            if self.folio_export_selected.is_empty() {
                self.folio_export_selected = valid_refs;
            }
        }

        let first_inspect = self
            .export_inspected_table
            .as_ref()
            .filter(|t| {
                self.snapshot
                    .folio_cards
                    .iter()
                    .any(|c| &c.table_ref == *t)
            })
            .cloned()
            .or_else(|| {
                self.snapshot
                    .folio_cards
                    .iter()
                    .find(|c| self.folio_export_selected.contains(&c.table_ref))
                    .map(|c| c.table_ref.clone())
            })
            .or_else(|| {
                self.snapshot
                    .folio_cards
                    .first()
                    .map(|c| c.table_ref.clone())
            });

        self.apply_action(
            WorkbenchAction::SwitchStage(SpatialStage::ExportStaging),
            "用户",
            window,
            cx,
        );
        if let Some(tbl) = first_inspect {
            self.inspect_export_table(tbl, cx);
        }
    }

    /// 切换批量导出工作台右侧实时预览的数据表（异步零阻塞读取前 500 行及精准列密级）
    pub(crate) fn inspect_export_table(&mut self, table: TableRef, cx: &mut Context<Self>) {
        self.export_inspected_table = Some(table.clone());
        let kernel = self.kernel.clone();
        let target = table.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let tbl_for_call = target.clone();
            let page_res = kernel
                .call(move |k| k.preview_table_for_export(&tbl_for_call, 500))
                .await
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if this.export_inspected_table.as_ref() != Some(&target) {
                    return;
                }
                match page_res {
                    Ok(page) => {
                        this.export_inspect_page = Some(page);
                        this.export_inspect_scroll_handle
                            .scroll_to_item(0, ScrollStrategy::Top);
                        this.export_inspect_h_scroll_handle
                            .set_offset(point(px(0.0), px(0.0)));
                    }
                    Err(err) => {
                        this.export_inspect_page = None;
                        this.show_ephemeral_toast(format!("预览表失败：{}", err), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 悬浮指令舱 ⇄ 全屏沉浸对话切换（进入或退出沉浸空间均自动收起悬浮回复卡，回到纯净业务画布）
    pub(crate) fn toggle_immersive_agent_mode(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent_floating_bubble_open = false;
        if self.snapshot.stage == SpatialStage::AgentSpace {
            let target = self.safe_base_stage();
            self.apply_action(WorkbenchAction::SwitchStage(target), "用户", window, cx);
        } else {
            self.db_menu_open = false;
            self.export_popover_open = false;
            self.folio_export_popover_open = false;
            self.open_filter_column = None;
            self.font_picker_open = false;
            self.apply_action(
                WorkbenchAction::SwitchStage(SpatialStage::AgentSpace),
                "用户",
                window,
                cx,
            );
            self.omni_input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// 打开或退出单页偏好设置（退出永远回到稳定业务基准页）
    pub(crate) fn toggle_preferences_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.stage == SpatialStage::Control {
            let target = self.safe_base_stage();
            self.font_picker_open = false;
            self.apply_action(WorkbenchAction::SwitchStage(target), "用户", window, cx);
        } else {
            self.db_menu_open = false;
            self.export_popover_open = false;
            self.folio_export_popover_open = false;
            self.open_filter_column = None;
            if self.control_section == ControlSection::Security {
                self.refresh_asset_radar(cx);
            }
            self.apply_action(
                WorkbenchAction::SwitchStage(SpatialStage::Control),
                "用户",
                window,
                cx,
            );
        }
    }

    /// 直达偏好设置的指定模块（供「沉浸页模型徽标」「AI 视界涉密链接」等快捷跳转）
    pub(crate) fn open_preferences_section(
        &mut self,
        section: ControlSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.control_section = section;
        self.db_menu_open = false;
        self.export_popover_open = false;
        self.folio_export_popover_open = false;
        self.open_filter_column = None;
        self.font_picker_open = false;
        if section == ControlSection::Security {
            self.refresh_asset_radar(cx);
        }
        if self.snapshot.stage != SpatialStage::Control {
            self.apply_action(
                WorkbenchAction::SwitchStage(SpatialStage::Control),
                "用户",
                window,
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// 异步刷新涉密治理中心「库表密级雷达」与「脱敏实测沙盘」实体字典（0 UI 阻塞）
    pub(crate) fn refresh_asset_radar(&mut self, cx: &mut Context<Self>) {
        let kernel = self.kernel.clone();
        cx.spawn(async move |this, cx| {
            let res = kernel
                .call(|guard| {
                    let items = guard.scan_asset_classification().ok();
                    let ents = guard.collect_secret_entity_values(500);
                    (items, ents)
                })
                .await;
            if let Ok((items_opt, ents)) = res {
                let _ = this.update(cx, |this, cx| {
                    if let Some(items) = items_opt {
                        this.asset_radar_items = items;
                    }
                    this.airlock_sim_entities = ents;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 统一运行当前激活的代码舱（SQL 模式跑 DuckDB，Python 模式跑内置 RustPython Workbench 沙箱）
    pub(crate) fn run_active_code_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.code_chamber_mode {
            CodeChamberMode::Sql => self.run_sql_editor_contents(window, cx),
            CodeChamberMode::Python => self.run_python_editor_contents(window, cx),
        }
    }

    /// 统一注释快捷键（SQL 用 `-- `，Python 用 `# `）
    pub(crate) fn toggle_active_editor_comments(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.code_chamber_mode {
            CodeChamberMode::Sql => self.toggle_sql_line_comments(window, cx),
            CodeChamberMode::Python => self.toggle_python_line_comments(window, cx),
        }
    }

    /// 在后台线程运行本地 Python Workbench 剧本（零 UI 阻塞，保留 L2 物理防误删护栏，完成后同步刷新工作台）
    pub(crate) fn run_python_editor_contents(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.python_running {
            self.show_ephemeral_toast("Python 剧本正在运行中，请稍候…", cx);
            return;
        }
        let code = {
            let ed = self.python_editor.read(cx);
            let sel = ed.selected_text().to_string();
            if !sel.trim().is_empty() {
                sel
            } else {
                ed.value().to_string()
            }
        };
        let trimmed = code.trim().to_string();
        if trimmed.is_empty() {
            self.show_ephemeral_toast("Python 编辑器内容为空", cx);
            return;
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.python_running = true;
        self.python_started_at = Some(Instant::now());
        self.python_cancel_flag = Some(cancel_flag.clone());
        self.last_python_output = None;
        let op_id = self.begin_heavy_op("正在运行 Python 剧本…", HeavyOpKind::Python, cx);

        let kernel = self.kernel.clone();
        let cfg = PythonWorkbenchConfig {
            posture: aurry_proto::SecurityPosture::TrustedIntranet,
            approval_mode: aurry_proto::ToolApprovalMode::Standard,
            local_trusted_context: true,
            // 用户手动执行的本地剧本不设人为超时与调用次数上限，随时可通过「停止」秒断
            timeout_secs: 0,
            max_bridge_calls: 0,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let k_for_py = kernel.clone();
        let _ = std::thread::Builder::new()
            .name("aurry-local-py-editor".into())
            .spawn(move || {
                let res =
                    run_workbench_script_cancellable(&trimmed, k_for_py, cfg, Some(cancel_flag));
                let _ = tx.send(res);
            });

        self.python_task = Some(cx.spawn(async move |this, cx| {
            match rx.await {
                Ok(res) => {
                    let next_snap = if res.as_ref().is_ok_and(|o| o.snapshot_mutated) {
                        kernel.snapshot().await.ok()
                    } else {
                        None
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.python_running = false;
                        this.python_started_at = None;
                        this.python_cancel_flag = None;
                        this.end_heavy_op(op_id, cx);
                        match res {
                            Ok(out) => {
                                let mut parts = vec![format!("{} 项动作", out.actions.len())];
                                if !out.created_tables.is_empty() {
                                    parts.push(format!("新表 {} 张", out.created_tables.len()));
                                }
                                if !out.charts.is_empty() {
                                    parts.push(format!("图表 {} 张", out.charts.len()));
                                }
                                if !out.exported_files.is_empty() {
                                    parts.push(format!("导出 {} 份", out.exported_files.len()));
                                }
                                if out.pending_l2_approval.is_some() {
                                    parts.push("已生成 L2 修改预演待确认".into());
                                }
                                let summary = parts.join(" · ");
                                let combined_stdout = match out.summary_markdown {
                                    Some(sm) if !out.stdout_log.is_empty() => {
                                        format!("{}\n\n{}", sm, out.stdout_log)
                                    }
                                    Some(sm) => sm,
                                    None => out.stdout_log,
                                };
                                let toast = format!(
                                    "Python 剧本完成（{}ms · {}）",
                                    out.elapsed_ms, summary
                                );
                                this.last_python_output = Some(PythonEditorRunResult {
                                    ok: true,
                                    elapsed_ms: out.elapsed_ms,
                                    summary,
                                    stdout: combined_stdout,
                                    created_tables: out.created_tables,
                                    exported_files: out.exported_files,
                                    charts_count: out.charts.len(),
                                });
                                if let Some(snap) = next_snap {
                                    *this.completion_items_shared.lock() =
                                        snap.completions.clone();
                                    this.reset_sheet_viewport(snap.sheet_page.as_ref(), cx);
                                    this.snapshot = snap;
                                }
                                this.show_ephemeral_toast(toast, cx);
                            }
                            Err(e) => {
                                let msg = format!("{}", e);
                                this.last_python_output = Some(PythonEditorRunResult {
                                    ok: false,
                                    elapsed_ms: 0,
                                    summary: "执行报错".into(),
                                    stdout: msg,
                                    created_tables: Vec::new(),
                                    exported_files: Vec::new(),
                                    charts_count: 0,
                                });
                                cx.notify();
                            }
                        }
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        this.python_running = false;
                        this.python_started_at = None;
                        this.python_cancel_flag = None;
                        this.end_heavy_op(op_id, cx);
                        this.last_python_output = Some(PythonEditorRunResult {
                            ok: false,
                            elapsed_ms: 0,
                            summary: "沙箱线程异常退出".into(),
                            stdout: "Python 沙箱通道意外中断".into(),
                            created_tables: Vec::new(),
                            exported_files: Vec::new(),
                            charts_count: 0,
                        });
                        cx.notify();
                    });
                }
            }
        }));
    }

    /// 原地格式化 SQL / Python 编辑器：
    /// - 若内容无变化直接保持原位；
    /// - 使用 `replace_all` 保留 `⌘Z` 撤销栈；
    /// - 智能锚定格式化前所在行与列位置并同步恢复视口滚动偏移，绝不跳回第一行！
    pub(crate) fn format_editor_in_place(
        &mut self,
        editor: &Entity<EditorState>,
        formatter: impl FnOnce(&str) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        editor.update(cx, |ed, cx| {
            let raw = ed.value().to_string();
            let formatted = formatter(&raw);
            if formatted == raw {
                ed.focus(window, cx);
                return;
            }

            let prev_pos = ed.cursor_position();
            let prev_scroll = ed.scroll_offset();
            let prev_scroll_y = ed.scroll_y_f64();
            let line_h = ed
                .line_height()
                .map(|h| f64::from(f32::from(h)))
                .unwrap_or(0.0);

            let old_lines: Vec<&str> = raw.split('\n').collect();
            let new_lines: Vec<&str> = formatted.split('\n').collect();
            let old_line_idx = (prev_pos.line as usize).min(old_lines.len().saturating_sub(1));
            let old_trimmed = old_lines
                .get(old_line_idx)
                .map(|l| l.trim())
                .unwrap_or("");

            // 优先在原行号附近 ±24 行内锚定相同代码行（抵消格式化增删空行导致的漂移）
            let mut target_line = old_line_idx.min(new_lines.len().saturating_sub(1));
            if !old_trimmed.is_empty() && !new_lines.is_empty() {
                for delta in 0..=24usize {
                    if let Some(up) = old_line_idx.checked_sub(delta)
                        && up < new_lines.len()
                        && new_lines[up].trim() == old_trimmed
                    {
                        target_line = up;
                        break;
                    }
                    let down = old_line_idx.saturating_add(delta);
                    if delta > 0 && down < new_lines.len() && new_lines[down].trim() == old_trimmed
                    {
                        target_line = down;
                        break;
                    }
                }
            }

            let max_col = new_lines
                .get(target_line)
                .map(|l| l.encode_utf16().count() as u32)
                .unwrap_or(0);
            let mut target_pos = prev_pos;
            target_pos.line = target_line as u32;
            target_pos.character = prev_pos.character.min(max_col);

            let line_delta = (target_line as isize) - (old_line_idx as isize);
            let next_scroll_y = if line_h > 0.5 {
                (prev_scroll_y - (line_delta as f64) * line_h).min(0.0)
            } else {
                prev_scroll_y.min(0.0)
            };

            ed.replace_all(formatted, window, cx);
            ed.set_cursor_position(target_pos, window, cx);
            ed.set_scroll_offset(point(prev_scroll.x, px(next_scroll_y as f32)), cx);
            ed.set_scroll_y_f64(next_scroll_y, cx);
        });
    }

    pub(crate) fn toggle_python_line_comments(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.python_editor.update(cx, |ed, cx| {
            let text = ed.value().to_string();
            let sel = ed.selected_range();
            let len = text.len();
            let start_b = sel.start.min(len);
            let end_b = sel.end.min(len);

            let line_start = text[..start_b].rfind('\n').map(|p| p + 1).unwrap_or(0);
            let line_end = if end_b > start_b && text.as_bytes().get(end_b - 1) == Some(&b'\n') {
                end_b - 1
            } else {
                text[end_b..]
                    .find('\n')
                    .map(|rel| end_b + rel)
                    .unwrap_or(len)
            };

            let slice = &text[line_start..line_end];
            let lines: Vec<&str> = slice.split('\n').collect();
            let non_empty_all_commented = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim_start().starts_with('#'));

            let toggled: Vec<String> = lines
                .iter()
                .map(|line| {
                    if line.trim().is_empty() {
                        (*line).to_string()
                    } else if non_empty_all_commented {
                        let indent_len = line.len() - line.trim_start().len();
                        let indent = &line[..indent_len];
                        let rest = &line[indent_len..];
                        let stripped = rest
                            .strip_prefix("# ")
                            .or_else(|| rest.strip_prefix('#'))
                            .unwrap_or(rest);
                        format!("{}{}", indent, stripped)
                    } else {
                        format!("# {}", line)
                    }
                })
                .collect();

            let prev_scroll = ed.scroll_offset();
            let prev_scroll_y = ed.scroll_y_f64();
            let replacement = toggled.join("\n");
            let next_full = format!("{}{}{}", &text[..line_start], replacement, &text[line_end..]);
            let next_sel_end = line_start + replacement.len();
            ed.replace_all(next_full, window, cx);
            ed.set_selected_range(line_start..next_sel_end, cx);
            ed.set_scroll_offset(prev_scroll, cx);
            ed.set_scroll_y_f64(prev_scroll_y, cx);
            ed.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn run_sql_editor_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (target_sql, is_partial) = {
            let ed = self.sql_editor.read(cx);
            let sel = ed.selected_text().to_string();
            if !sel.trim().is_empty() {
                (sel, true)
            } else {
                (ed.value().to_string(), false)
            }
        };
        let trimmed = target_sql.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let tag = if is_partial { "选中片段" } else { "SQL 查询" };
        self.apply_action(
            WorkbenchAction::ExecuteSheetSql {
                sql: trimmed,
                summary_tag: Some(tag.into()),
            },
            "用户",
            window,
            cx,
        );
    }

    pub(crate) fn toggle_sql_line_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sql_editor.update(cx, |ed, cx| {
            let text = ed.value().to_string();
            let sel = ed.selected_range();
            let len = text.len();
            let start_b = sel.start.min(len);
            let end_b = sel.end.min(len);

            let line_start = text[..start_b].rfind('\n').map(|p| p + 1).unwrap_or(0);
            let line_end = if end_b > start_b && text.as_bytes().get(end_b - 1) == Some(&b'\n') {
                end_b - 1
            } else {
                text[end_b..]
                    .find('\n')
                    .map(|rel| end_b + rel)
                    .unwrap_or(len)
            };

            let slice = &text[line_start..line_end];
            let lines: Vec<&str> = slice.split('\n').collect();
            let non_empty_all_commented = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim_start().starts_with("--"));

            let toggled: Vec<String> = lines
                .iter()
                .map(|line| {
                    if line.trim().is_empty() {
                        (*line).to_string()
                    } else if non_empty_all_commented {
                        let indent_len = line.len() - line.trim_start().len();
                        let indent = &line[..indent_len];
                        let rest = &line[indent_len..];
                        let stripped = rest
                            .strip_prefix("-- ")
                            .or_else(|| rest.strip_prefix("--"))
                            .unwrap_or(rest);
                        format!("{}{}", indent, stripped)
                    } else {
                        format!("-- {}", line)
                    }
                })
                .collect();

            let prev_scroll = ed.scroll_offset();
            let prev_scroll_y = ed.scroll_y_f64();
            let replacement = toggled.join("\n");
            let next_full = format!("{}{}{}", &text[..line_start], replacement, &text[line_end..]);
            let next_sel_end = line_start + replacement.len();
            ed.replace_all(next_full, window, cx);
            ed.set_selected_range(line_start..next_sel_end, cx);
            ed.set_scroll_offset(prev_scroll, cx);
            ed.set_scroll_y_f64(prev_scroll_y, cx);
            ed.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_column_filter_popover(
        &mut self,
        col_name: String,
        anchor_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing_expr = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| {
                p.active_filters
                    .iter()
                    .find(|f| f.column == col_name)
                    .map(|f| f.raw_expr.clone())
            })
            .unwrap_or_default();

        self.open_filter_column = Some((col_name, anchor_x));
        self.filter_error_msg = None;
        self.column_filter_input.update(cx, |st, cx| {
            st.set_value(existing_expr, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn apply_open_column_filter(
        &mut self,
        raw_expr: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((col_name, _)) = self.open_filter_column.clone() else {
            return;
        };
        let trimmed = raw_expr.trim().to_string();
        let action = WorkbenchAction::SetColumnFilter {
            column: col_name,
            expression: if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            },
        };
        let op_id = self.begin_heavy_op("正在应用筛选…", HeavyOpKind::Write, cx);
        let kernel = self.kernel.clone();
        self.action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = kernel.dispatch_and_snapshot(action, "用户").await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.end_heavy_op(op_id, cx);
                match res {
                    Ok((next_snap, _)) => {
                        this.reset_sheet_viewport(next_snap.sheet_page.as_ref(), cx);
                        if let Some(ref page) = next_snap.sheet_page {
                            let sql_copy = page.sql.clone();
                            this.sql_editor.update(cx, |ed, cx| {
                                ed.set_value(sql_copy, window, cx);
                            });
                        }
                        this.snapshot = next_snap;
                        this.open_filter_column = None;
                        this.filter_error_msg = None;
                        if let Some(ref prof) = this.column_profile {
                            let cname = prof.column_name.clone();
                            let gran = this.profile_temporal_granularity;
                            this.request_column_profile_with_granularity(cname, gran, cx);
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.filter_error_msg = Some(format!("{}", err));
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(crate) fn request_column_profile(&mut self, col_name: String, cx: &mut Context<Self>) {
        self.request_column_profile_with_granularity(col_name, TemporalGranularity::Auto, cx);
    }

    pub(crate) fn request_column_profile_with_granularity(
        &mut self,
        col_name: String,
        granularity: TemporalGranularity,
        cx: &mut Context<Self>,
    ) {
        self.profile_loading_col = Some(col_name.clone());
        self.profile_temporal_granularity = granularity;
        let kernel = self.kernel.clone();
        let target_col = col_name.clone();
        cx.notify();

        self.profile_task = Some(cx.spawn(async move |this, cx| {
            let res = kernel
                .call(move |k| k.profile_column(&target_col, granularity))
                .await
                .and_then(|r| r);

            let _ = this.update(cx, |this, cx| {
                this.profile_loading_col = None;
                match res {
                    Ok(profile) => {
                        this.column_profile = Some(profile);
                    }
                    Err(e) => {
                        this.show_ephemeral_toast(format!("列分布计算失败：{}", e), cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    /// 构建实时焦点态势快照（支撑隐式视线指代：当前库/表/聚焦列/框选范围/活跃筛选排序）
    pub(crate) fn build_focus_context(&self) -> FocusContext {
        let stage_label = match self.snapshot.stage {
            SpatialStage::Folio => "库表总览画卷",
            SpatialStage::Sheet => "全屏数据表",
            SpatialStage::ImportStaging => "导入预演台",
            SpatialStage::ExportStaging => "批量导出工作台",
            SpatialStage::Control => "偏好与涉密护栏",
            SpatialStage::AgentSpace => "全屏沉浸对话",
        }
        .to_string();

        let (selected_row_range, selected_columns) =
            if let (Some((r1, r2, c1, c2)), Some(page)) =
                (self.normalized_selection_rect(), self.snapshot.sheet_page.as_ref())
            {
                let cols: Vec<String> = page
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| *idx >= c1 && *idx <= c2)
                    .map(|(_, c)| c.name.clone())
                    .collect();
                (Some((r1, r2)), cols)
            } else {
                (None, Vec::new())
            };

        let (active_filters, active_sorts) = if let Some(ref page) = self.snapshot.sheet_page {
            let fs = page
                .active_filters
                .iter()
                .map(|f| f.display_chip.clone())
                .collect();
            let ss = page
                .sort_states
                .iter()
                .map(|s| format!("{}({})", s.column, if s.descending { "降序" } else { "升序" }))
                .collect();
            (fs, ss)
        } else {
            (Vec::new(), Vec::new())
        };

        FocusContext {
            db_title: self.snapshot.workspace_kind.display_title(),
            is_in_memory: self.snapshot.workspace_kind.is_in_memory(),
            stage_label,
            active_table: self.snapshot.focused_table.clone(),
            focused_column: self.focused_sheet_column.clone(),
            selected_row_range,
            selected_columns,
            active_filters,
            active_sorts,
            excluded_tables: self.ai_excluded_tables.iter().cloned().collect(),
        }
    }

    /// 悬浮指令舱上方动态大模型建议的上下文缓存键
    pub(crate) fn suggestion_context_key(&self) -> String {
        let stage_tag = match self.snapshot.stage {
            SpatialStage::Folio => "folio",
            SpatialStage::Sheet => "sheet",
            SpatialStage::ImportStaging => "import",
            SpatialStage::ExportStaging => "export",
            SpatialStage::Control => "control",
            SpatialStage::AgentSpace => "agent",
        };
        let tbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| format!("{}.{}", t.schema, t.name))
            .unwrap_or_default();
        let col = self.focused_sheet_column.as_deref().unwrap_or("");
        format!(
            "{}|{}|{}|{}|{}",
            self.snapshot.workspace_kind.display_title(),
            stage_tag,
            self.snapshot.folio_cards.len(),
            tbl,
            col
        )
    }

    /// 是否具备调用大模型接口生成动态建议的条件（非零出网模式且已配置密钥或本机/内网模型）
    pub(crate) fn can_request_ai_suggestions(&self) -> bool {
        if self.snapshot.settings.security_posture == aurry_proto::SecurityPosture::OfflineAirgap {
            return false;
        }
        if self.snapshot.folio_cards.is_empty() && self.snapshot.sheet_page.is_none() {
            return false;
        }
        self.snapshot
            .settings
            .llm_config
            .provider
            .is_local_or_intranet()
            || self.snapshot.llm_api_key_masked.is_some()
    }

    /// 异步向当前已配置的大模型请求悬浮窗上方的 3 枚定制分析建议（带防抖与缓存）
    pub(crate) fn request_ai_suggestions(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && !self.snapshot.settings.llm_config.auto_ai_suggestions {
            return;
        }
        if !self.can_request_ai_suggestions() {
            if force {
                self.show_ephemeral_toast(
                    "请先在「设置 → 智能助手」配置大模型接口（且非零出网模式）",
                    cx,
                );
            }
            return;
        }
        if matches!(
            self.snapshot.stage,
            SpatialStage::Control | SpatialStage::ImportStaging | SpatialStage::ExportStaging
        ) {
            return;
        }

        let key = self.suggestion_context_key();
        if !force
            && (self.ai_suggestions_cache.contains_key(&key)
                || self.ai_suggestions_loading_key.as_deref() == Some(key.as_str()))
        {
            return;
        }

        self.ai_suggestions_seq = self.ai_suggestions_seq.wrapping_add(1);
        let seq = self.ai_suggestions_seq;
        self.ai_suggestions_loading_key = Some(key.clone());
        let focus = self.build_focus_context();
        let kernel = self.kernel.clone();
        let runtime = self.agent_runtime.clone();
        let delay_ms = if force { 10 } else { 360 };
        cx.notify();

        self.ai_suggestions_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;

            // 若防抖窗口内上下文已切换则静默取消本次请求
            let still_current = this
                .update(cx, |this, _| this.ai_suggestions_seq == seq)
                .unwrap_or(false);
            if !still_current {
                return;
            }

            let rx = runtime.spawn_ai_suggestions(focus, kernel);
            match rx.await {
                Ok(result) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.ai_suggestions_loading_key.as_deref() == Some(key.as_str()) {
                            this.ai_suggestions_loading_key = None;
                        }
                        match result {
                            Ok(chips) if !chips.is_empty() => {
                                if this.ai_suggestions_cache.len() >= 24 {
                                    this.ai_suggestions_cache.clear();
                                }
                                this.ai_suggestions_cache.insert(key.clone(), chips);
                            }
                            Err(err) if force => {
                                this.show_ephemeral_toast(
                                    format!("大模型建议刷新失败：{}", err),
                                    cx,
                                );
                            }
                            _ => {}
                        }
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.ai_suggestions_loading_key.as_deref() == Some(key.as_str()) {
                            this.ai_suggestions_loading_key = None;
                            cx.notify();
                        }
                    });
                }
            }
        }));
    }

    /// 将当前输入框中正在编辑的名称/端点/模型写回 `cfg` 对应槽位（内置预设或自定义接口）
    fn stash_active_llm_inputs_into(&self, cfg: &mut LlmConfig, cx: &Context<Self>) {
        let cur_url = self.llm_base_url_input.read(cx).value().trim().to_string();
        let cur_model = self.llm_model_input.read(cx).value().trim().to_string();
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            let cur_name = self
                .llm_custom_name_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                if !cur_name.is_empty() {
                    ep.name = cur_name;
                }
                if !cur_url.is_empty() {
                    ep.base_url = cur_url.clone();
                }
                if !cur_model.is_empty() {
                    ep.model = cur_model.clone();
                }
            }
            if !cur_url.is_empty() {
                cfg.base_url = cur_url;
            }
            if !cur_model.is_empty() {
                cfg.model = cur_model;
            }
        } else {
            let prev_key = cfg.provider.key().to_string();
            let saved_prev_url = if cur_url.is_empty() {
                cfg.base_url.clone()
            } else {
                cur_url
            };
            let saved_prev_model = if cur_model.is_empty() {
                cfg.model.clone()
            } else {
                cur_model
            };
            if !saved_prev_url.is_empty() || !saved_prev_model.is_empty() {
                cfg.provider_profiles.insert(
                    prev_key,
                    LlmProviderSavedProfile {
                        base_url: saved_prev_url,
                        model: saved_prev_model,
                    },
                );
            }
        }
    }

    /// 偏好页一键切换内置模型预设（切换不同供应商时自动记忆当前自定义或内置配置）
    pub(crate) fn select_llm_preset(
        &mut self,
        preset: LlmProviderPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.is_none() && cfg.provider == preset {
            return;
        }
        self.stash_active_llm_inputs_into(&mut cfg, cx);

        cfg.active_custom_endpoint_id = None;
        cfg.provider = preset;
        if let Some(remembered) = cfg.provider_profiles.get(preset.key()).cloned() {
            cfg.base_url = if remembered.base_url.trim().is_empty() {
                preset.default_base_url().to_string()
            } else {
                remembered.base_url
            };
            cfg.model = if remembered.model.trim().is_empty() {
                preset.default_model().to_string()
            } else {
                remembered.model
            };
        } else {
            cfg.base_url = preset.default_base_url().to_string();
            cfg.model = preset.default_model().to_string();
        }
        let url_copy = cfg.base_url.clone();
        let model_copy = cfg.model.clone();
        self.llm_custom_name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.llm_base_url_input
            .update(cx, |s, cx| s.set_value(url_copy, window, cx));
        self.llm_model_input
            .update(cx, |s, cx| s.set_value(model_copy, window, cx));
        self.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.llm_test_status = None;
        self.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 新增自定义名称大模型接口（支持不限个数，独立端点/模型/协议/钥匙串密钥）
    pub(crate) fn add_custom_llm_endpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        self.stash_active_llm_inputs_into(&mut cfg, cx);

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let next_idx = cfg.custom_endpoints.len() + 1;
        let new_ep = CustomLlmEndpoint {
            id: format!("ep_{}_{}", now_ms, next_idx),
            name: format!("自定义接口 {}", next_idx),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            wire_format: LlmWireFormat::OpenAiCompat,
        };
        let ep_id = new_ep.id.clone();
        let ep_name = new_ep.name.clone();
        let ep_url = new_ep.base_url.clone();
        let ep_model = new_ep.model.clone();

        cfg.custom_endpoints.push(new_ep);
        cfg.active_custom_endpoint_id = Some(ep_id);
        cfg.provider = LlmProviderPreset::CustomOpenAi;
        cfg.base_url = ep_url.clone();
        cfg.model = ep_model.clone();

        self.llm_custom_name_input.update(cx, |s, cx| {
            s.set_value(ep_name, window, cx);
            s.focus(window, cx);
        });
        self.llm_base_url_input
            .update(cx, |s, cx| s.set_value(ep_url, window, cx));
        self.llm_model_input
            .update(cx, |s, cx| s.set_value(ep_model, window, cx));
        self.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.llm_test_status = None;
        self.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已新增自定义大模型接口，请填写名称、端点与模型后保存", cx);
    }

    /// 切换至指定的自定义名称大模型接口
    pub(crate) fn select_custom_llm_endpoint(
        &mut self,
        endpoint_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.as_deref() == Some(endpoint_id.as_str()) {
            return;
        }
        self.stash_active_llm_inputs_into(&mut cfg, cx);
        let Some(ep) = cfg
            .custom_endpoints
            .iter()
            .find(|e| e.id == endpoint_id)
            .cloned()
        else {
            return;
        };
        cfg.active_custom_endpoint_id = Some(ep.id);
        cfg.provider = LlmProviderPreset::CustomOpenAi;
        cfg.base_url = ep.base_url.clone();
        cfg.model = ep.model.clone();

        self.llm_custom_name_input
            .update(cx, |s, cx| s.set_value(ep.name, window, cx));
        self.llm_base_url_input
            .update(cx, |s, cx| s.set_value(ep.base_url, window, cx));
        self.llm_model_input
            .update(cx, |s, cx| s.set_value(ep.model, window, cx));
        self.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.llm_test_status = None;
        self.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 切换当前自定义接口的线缆协议（OpenAI 兼容 / Anthropic / Gemini）
    pub(crate) fn set_active_custom_wire_format(
        &mut self,
        fmt: LlmWireFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        self.stash_active_llm_inputs_into(&mut cfg, cx);
        let Some(active_id) = cfg.active_custom_endpoint_id.clone() else {
            return;
        };
        if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
            ep.wire_format = fmt;
        }
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 删除指定自定义大模型接口并清理其专属钥匙串密钥
    pub(crate) fn delete_custom_llm_endpoint(
        &mut self,
        endpoint_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        let removed_name = cfg
            .custom_endpoints
            .iter()
            .find(|e| e.id == endpoint_id)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "自定义接口".into());
        cfg.custom_endpoints.retain(|e| e.id != endpoint_id);

        let clear_key = format!("custom:{}", endpoint_id);
        self.apply_action(
            WorkbenchAction::ClearLlmApiKey {
                provider_key: clear_key,
            },
            "用户",
            window,
            cx,
        );

        if cfg.active_custom_endpoint_id.as_deref() == Some(endpoint_id.as_str()) {
            if let Some(next_ep) = cfg.custom_endpoints.last().cloned() {
                cfg.active_custom_endpoint_id = Some(next_ep.id);
                cfg.provider = LlmProviderPreset::CustomOpenAi;
                cfg.base_url = next_ep.base_url.clone();
                cfg.model = next_ep.model.clone();
                self.llm_custom_name_input
                    .update(cx, |s, cx| s.set_value(next_ep.name, window, cx));
            } else {
                cfg.active_custom_endpoint_id = None;
                cfg.provider = LlmProviderPreset::DeepSeek;
                cfg.base_url = LlmProviderPreset::DeepSeek.default_base_url().to_string();
                cfg.model = LlmProviderPreset::DeepSeek.default_model().to_string();
                self.llm_custom_name_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
            let u = cfg.base_url.clone();
            let m = cfg.model.clone();
            self.llm_base_url_input
                .update(cx, |s, cx| s.set_value(u, window, cx));
            self.llm_model_input
                .update(cx, |s, cx| s.set_value(m, window, cx));
            self.llm_api_key_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.llm_test_status = None;
            self.llm_probe_report = None;
        }

        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(format!("已删除自定义接口「{}」", removed_name), cx);
    }

    /// 显式按需将当前供应商的端点与模型名恢复为官方默认推荐值
    pub(crate) fn reset_current_llm_preset_defaults(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.is_some() {
            return;
        }
        let preset = cfg.provider;
        cfg.base_url = preset.default_base_url().to_string();
        cfg.model = preset.default_model().to_string();
        cfg.provider_profiles.remove(preset.key());
        let url_copy = cfg.base_url.clone();
        let model_copy = cfg.model.clone();
        self.llm_base_url_input
            .update(cx, |s, cx| s.set_value(url_copy, window, cx));
        self.llm_model_input
            .update(cx, |s, cx| s.set_value(model_copy, window, cx));
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已恢复当前供应商默认端点与推荐模型", cx);
    }

    /// 偏好页保存当前模型连接配置与可选新 API Key（同时支持内置预设与自定义名称接口）
    pub(crate) fn save_llm_config_from_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg: LlmConfig = self.snapshot.settings.llm_config.clone();
        let name_val = self
            .llm_custom_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let url_val = self.llm_base_url_input.read(cx).value().trim().to_string();
        let model_val = self.llm_model_input.read(cx).value().trim().to_string();
        let raw_key = self.llm_api_key_input.read(cx).value().trim().to_string();
        if !url_val.is_empty() {
            cfg.base_url = url_val.clone();
        }
        if !model_val.is_empty() {
            cfg.model = model_val.clone();
        }
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                if !name_val.is_empty() {
                    ep.name = name_val;
                }
                ep.base_url = cfg.base_url.clone();
                ep.model = cfg.model.clone();
            }
        } else {
            cfg.provider_profiles.insert(
                cfg.provider.key().to_string(),
                LlmProviderSavedProfile {
                    base_url: cfg.base_url.clone(),
                    model: cfg.model.clone(),
                },
            );
        }
        let key_opt = if raw_key.is_empty() {
            None
        } else {
            Some(raw_key)
        };
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: key_opt,
            },
            "用户",
            window,
            cx,
        );
        self.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.show_ephemeral_toast("模型引擎配置已保存", cx);
    }

    /// 从探测结果清单中一键点选模型（自动填充模型名、持久化配置，并同步实测上下文窗口）
    pub(crate) fn select_probed_llm_model(
        &mut self,
        info: ProbedModelInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        cfg.model = info.id.clone();
        cfg.context_window_tokens = if info.source.contains("实测") {
            info.context_window.unwrap_or(0)
        } else {
            0
        };
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                ep.model = cfg.model.clone();
            }
        } else {
            cfg.provider_profiles.insert(
                cfg.provider.key().to_string(),
                LlmProviderSavedProfile {
                    base_url: cfg.base_url.clone(),
                    model: cfg.model.clone(),
                },
            );
        }
        let ctx_short = format_token_count_short(cfg.effective_context_window());
        self.llm_model_input
            .update(cx, |s, cx| s.set_value(info.id.clone(), window, cx));
        if let Some(ref mut rep) = self.llm_probe_report {
            rep.active_model = info.clone();
        }
        self.agent_model_menu_open = false;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已切换模型：{}（上下文 {}）", info.id, ctx_short),
            cx,
        );
    }

    /// 偏好页异步「一键探测模型与连通」（真实拉取模型清单 + 窗口元数据 + 连通延迟）
    pub(crate) fn run_llm_connectivity_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_llm_config_from_inputs(window, cx);
        self.llm_testing = true;
        self.llm_test_status = None;
        cx.notify();

        let kernel = self.kernel.clone();
        let rx = self.agent_runtime.spawn_llm_probe(kernel.clone());
        cx.spawn_in(window, async move |this, cx| {
            match rx.await {
                Ok(result) => {
                    let next_snap = kernel.snapshot().await.ok();
                    let _ = this.update_in(cx, |this, win, cx| {
                        this.llm_testing = false;
                        match result {
                            Ok(report) => {
                                let status_line =
                                    format!("{} · {} ms", report.summary, report.latency_ms);
                                this.llm_test_status = Some((true, status_line));
                                if this.snapshot.settings.llm_config.context_window_tokens == 0
                                    && report.active_model.source.contains("实测")
                                    && let Some(real_ctx) = report.active_model.context_window
                                {
                                    let mut next_cfg = this.snapshot.settings.llm_config.clone();
                                    next_cfg.context_window_tokens = real_ctx;
                                    this.apply_action(
                                        WorkbenchAction::UpdateLlmConfig {
                                            config: next_cfg,
                                            api_key: None,
                                        },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }
                                this.llm_probe_report = Some(report);
                            }
                            Err(err) => {
                                this.llm_test_status = Some((false, err));
                            }
                        }
                        if let Some(snap) = next_snap {
                            this.snapshot = snap;
                        }
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        this.llm_testing = false;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn workspace_key_and_label(kind: &WorkspaceKind) -> (String, String) {
        match kind {
            WorkspaceKind::InMemory => ("__memory__".to_string(), "临时工作台".to_string()),
            WorkspaceKind::UserFile(p) => (p.to_string_lossy().into_owned(), kind.display_title()),
        }
    }

    #[allow(clippy::type_complexity)]
    fn load_persisted_agent_sessions_for_boot(
        kernel: &KernelHandle,
        ws_kind: &WorkspaceKind,
    ) -> (
        String,
        String,
        String,
        Vec<AgentTurnRecord>,
        Arc<Mutex<AgentSessionState>>,
        Vec<AgentSessionRecord>,
        usize,
    ) {
        let (def_key, def_label) = Self::workspace_key_and_label(ws_kind);
        let saved = kernel
            .list_agent_conversations_blocking(48)
            .unwrap_or_default();

        let mut parsed_list: Vec<AgentSessionRecord> = Vec::new();
        let mut next_id = 1usize;
        for rec in saved {
            let Ok(mut turns) = serde_json::from_str::<Vec<AgentTurnRecord>>(&rec.turns_json) else {
                continue;
            };
            if turns.is_empty() {
                continue;
            }
            // 防呆自愈：重启后任何未确认的历史 `ask_user` 决策卡均已无活跃 oneshot 接收端，自动标为已过期，绝不误吞新对话输入！
            for t in &mut turns {
                t.is_streaming = false;
                if let Some(ref mut dec) = t.pending_decision
                    && dec.answered_choice.is_none()
                {
                    dec.answered_choice = Some("（会话重启前未确认）".to_string());
                }
            }
            let state: AgentSessionState =
                serde_json::from_str(&rec.brain_json).unwrap_or_default();
            parsed_list.push(AgentSessionRecord {
                id: next_id,
                session_uid: rec.session_id,
                workspace_key: rec.workspace_key,
                workspace_label: rec.workspace_label,
                title: rec.title,
                updated_label: rec.updated_label,
                turns,
                session_state: Arc::new(Mutex::new(state)),
            });
            next_id += 1;
        }

        if let Some(latest) = parsed_list.first().cloned() {
            // `list_agent_conversations` 按 updated_ts DESC 返回，UI 历史区 `.rev()` 展示，所以其余项反转后最旧在前、最新在后
            let mut archived: Vec<AgentSessionRecord> = parsed_list.into_iter().skip(1).collect();
            archived.reverse();
            return (
                latest.session_uid,
                latest.workspace_key,
                latest.workspace_label,
                latest.turns,
                latest.session_state,
                archived,
                next_id,
            );
        }

        (
            format!("sess_{}", uuid::Uuid::new_v4().simple()),
            def_key,
            def_label,
            Vec::new(),
            Arc::new(Mutex::new(AgentSessionState::new())),
            Vec::new(),
            1,
        )
    }

    /// 将当前活跃沉浸式星轨对话非阻塞持久化写入 `meta.sqlite`（跨关闭/重启完整保留）
    pub(crate) fn persist_active_agent_session(&self) {
        if self.agent_turns.is_empty() {
            return;
        }
        let title = self
            .agent_turns
            .first()
            .map(|t| {
                let s: String = t.prompt.chars().take(28).collect();
                if t.prompt.chars().count() > 28 {
                    format!("{}…", s)
                } else {
                    s
                }
            })
            .unwrap_or_else(|| "星轨业务对话".to_string());
        let updated_label = self
            .agent_turns
            .last()
            .map(|t| t.timestamp_label.clone())
            .unwrap_or_default();
        let (cur_key, cur_label) = Self::workspace_key_and_label(&self.snapshot.workspace_kind);
        let (ws_key, ws_label) = if cur_key != "__memory__" {
            (cur_key, cur_label)
        } else {
            (
                self.active_agent_session_ws_key.clone(),
                self.active_agent_session_ws_label.clone(),
            )
        };
        let Ok(turns_json) = serde_json::to_string(&self.agent_turns) else {
            return;
        };
        let brain_json = {
            let guard = self.agent_session_state.lock();
            serde_json::to_string(&*guard).unwrap_or_else(|_| "{}".to_string())
        };
        let rec = aurry_proto::PersistedAgentSessionRecord {
            session_id: self.active_agent_session_uid.clone(),
            workspace_key: ws_key,
            workspace_label: ws_label,
            title,
            updated_ts: chrono::Utc::now().timestamp(),
            updated_label,
            turn_count: self.agent_turns.len(),
            turns_json,
            brain_json,
        };
        self.kernel.save_agent_conversation_async(rec);
    }

    /// 永久删除某条已归档的历史沉浸式星轨会话（内存清单与 `meta.sqlite` 同步清理）
    pub(crate) fn delete_archived_agent_session(
        &mut self,
        target_id: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(pos) = self.agent_sessions.iter().position(|s| s.id == target_id) {
            let removed = self.agent_sessions.remove(pos);
            self.kernel
                .delete_agent_conversation_async(removed.session_uid);
            cx.notify();
        }
    }

    /// 开启全新星轨会话（若当前会话非空，自动归档并持久化至悬浮会话清单，零丢失）
    pub(crate) fn start_new_agent_session(&mut self, cx: &mut Context<Self>) {
        self.stop_active_agent_stream(cx);
        if !self.agent_turns.is_empty() {
            self.persist_active_agent_session();
            let title = self
                .agent_turns
                .first()
                .map(|t| {
                    let s: String = t.prompt.chars().take(28).collect();
                    if t.prompt.chars().count() > 28 {
                        format!("{}…", s)
                    } else {
                        s
                    }
                })
                .unwrap_or_else(|| "历史星轨对话".to_string());
            let updated_label = self
                .agent_turns
                .last()
                .map(|t| t.timestamp_label.clone())
                .unwrap_or_default();
            let sid = self.next_agent_session_id;
            self.next_agent_session_id = self.next_agent_session_id.wrapping_add(1);
            let turns = std::mem::take(&mut self.agent_turns);
            let prev_state = std::mem::replace(
                &mut self.agent_session_state,
                Arc::new(Mutex::new(AgentSessionState::new())),
            );
            let (cur_key, cur_label) =
                Self::workspace_key_and_label(&self.snapshot.workspace_kind);
            let prev_uid = std::mem::replace(
                &mut self.active_agent_session_uid,
                format!("sess_{}", uuid::Uuid::new_v4().simple()),
            );
            let prev_ws_key =
                std::mem::replace(&mut self.active_agent_session_ws_key, cur_key);
            let prev_ws_label =
                std::mem::replace(&mut self.active_agent_session_ws_label, cur_label);
            self.agent_sessions.push(AgentSessionRecord {
                id: sid,
                session_uid: prev_uid,
                workspace_key: prev_ws_key,
                workspace_label: prev_ws_label,
                title,
                updated_label,
                turns,
                session_state: prev_state,
            });
            if self.agent_sessions.len() > 48 {
                self.agent_sessions.remove(0);
            }
        } else {
            let (cur_key, cur_label) =
                Self::workspace_key_and_label(&self.snapshot.workspace_kind);
            self.active_agent_session_uid = format!("sess_{}", uuid::Uuid::new_v4().simple());
            self.active_agent_session_ws_key = cur_key;
            self.active_agent_session_ws_label = cur_label;
            self.agent_session_state = Arc::new(Mutex::new(AgentSessionState::new()));
        }
        self.selected_agent_turn = None;
        self.agent_thinking_expanded.clear();
        self.selected_artifact_step.clear();
        self.agent_session_menu_open = false;
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        self.show_ephemeral_toast("已开启全新星轨会话（原对话已永久保存）", cx);
        cx.notify();
    }

    /// 沉浸式对话流滚轮智能跟随控制：
    /// 用户向上翻阅历史立即暂停吸底并浮现「回到底部」胶囊；滚回底部区域自动恢复吸底跟随
    pub(crate) fn on_agent_stream_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_y = f32::from(ev.delta.pixel_delta(px(20.0)).y);
        let off_y = f32::from(self.agent_scroll_handle.offset().y);
        let max_y = f32::from(self.agent_scroll_handle.max_offset().y);
        // 预测本次滚轮后的距底距离（offset.y <= 0, max_y >= 0, dist_from_bottom = max_y + off_y）
        let predicted_off_y = (off_y + delta_y).clamp(-max_y, 0.0);
        let dist_from_bottom = (max_y + predicted_off_y).max(0.0);

        let prev_follow = self.agent_auto_follow;
        let prev_pill = self.agent_scroll_show_bottom_pill;
        let prev_sel = self.selected_agent_turn;

        if delta_y > 0.5 && dist_from_bottom > 36.0 {
            self.agent_auto_follow = false;
        } else if dist_from_bottom <= 48.0 {
            self.agent_auto_follow = true;
        }
        self.agent_scroll_show_bottom_pill = !self.agent_auto_follow && dist_from_bottom > 96.0;

        if !self.agent_turns.is_empty() {
            let visible_ix = if dist_from_bottom <= 48.0 {
                self.agent_turns.len() - 1
            } else {
                self.agent_scroll_handle
                    .top_item()
                    .min(self.agent_turns.len() - 1)
            };
            self.selected_agent_turn = Some(visible_ix);
        }

        if prev_follow != self.agent_auto_follow
            || prev_pill != self.agent_scroll_show_bottom_pill
            || prev_sel != self.selected_agent_turn
        {
            cx.notify();
        }
    }

    /// 指令舱上方悬浮回复框滚轮智能吸底控制
    pub(crate) fn on_hud_reply_wheel(&mut self, ev: &ScrollEvent, _cx: &mut Context<Self>) {
        let delta_y = f32::from(ev.delta.pixel_delta(px(20.0)).y);
        let off_y = f32::from(self.hud_reply_scroll_handle.offset().y);
        let max_y = f32::from(self.hud_reply_scroll_handle.max_offset().y);
        let predicted_off_y = (off_y + delta_y).clamp(-max_y, 0.0);
        let dist_from_bottom = (max_y + predicted_off_y).max(0.0);
        if delta_y > 0.5 && dist_from_bottom > 24.0 {
            self.hud_reply_auto_follow = false;
        } else if dist_from_bottom <= 36.0 {
            self.hud_reply_auto_follow = true;
        }
    }

    /// 左侧微刻点精准跳转至指定对话章节顶部，并同步右侧全息视界舱
    pub(crate) fn jump_agent_to_turn(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.agent_turns.len() {
            return;
        }
        self.selected_agent_turn = Some(idx);
        let is_last = idx + 1 == self.agent_turns.len();
        self.agent_auto_follow = is_last;
        self.agent_scroll_show_bottom_pill = !is_last;
        self.agent_scroll_handle.scroll_to_top_of_item(idx);
        cx.notify();
    }

    /// 一键吸底回看最新对话并重新开启智能跟随
    pub(crate) fn jump_agent_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        if let Some(last) = self.agent_turns.len().checked_sub(1) {
            self.selected_agent_turn = Some(last);
        }
        self.agent_scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    /// 将任意步骤或 Markdown 代码块中的 SQL 一键载入 SQL 编辑器并切至数据表视图复现
    pub(crate) fn load_sql_into_editor_and_open(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = sql.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.code_chamber_mode = CodeChamberMode::Sql;
        self.sql_pane_open = true;
        self.sql_editor.update(cx, |ed, cx| {
            ed.set_value(trimmed.clone(), window, cx);
            ed.focus(window, cx);
        });
        self.apply_action(
            WorkbenchAction::SwitchStage(SpatialStage::Sheet),
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已载入 SQL 至工作台编辑器（⌘↵ / Ctrl+Enter 即可复现运行）", cx);
    }

    /// 将任意步骤或 Markdown 代码块中的 Python 剧本一键载入本地 Python 编辑器并切至数据表视图微调复跑
    pub(crate) fn load_python_into_editor_and_open(
        &mut self,
        script: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = script.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.code_chamber_mode = CodeChamberMode::Python;
        self.sql_pane_open = true;
        self.python_editor.update(cx, |ed, cx| {
            ed.set_value(trimmed.clone(), window, cx);
            ed.focus(window, cx);
        });
        self.apply_action(
            WorkbenchAction::SwitchStage(SpatialStage::Sheet),
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已载入 Python 剧本至代码舱（⌘↵ / Ctrl+Enter 零 Token 本地复跑）", cx);
    }

    /// 将任意已验证的 Python 剧本一键固化为 0 Token 本地可复跑配方（`/配方名`）
    pub(crate) fn save_python_script_as_recipe(
        &mut self,
        suggested_title: &str,
        script: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = script.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let clean_name: String = suggested_title
            .trim()
            .trim_start_matches("Python 剧本 · ")
            .trim_start_matches("Python Workbench · ")
            .trim_start_matches("RustPython 离线清洗 → ")
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '/')
            .take(14)
            .collect();
        let trigger = if clean_name.is_empty() {
            "/本地脚本配方".to_string()
        } else {
            format!("/{}", clean_name)
        };
        let desc = if suggested_title.trim().is_empty() {
            "0 Token 本地可复跑 Python 配方".to_string()
        } else {
            format!("0 Token 配方 · {}", suggested_title.trim())
        };
        self.apply_action(
            WorkbenchAction::SavePythonRecipe {
                trigger: trigger.clone(),
                description: desc,
                script: trimmed,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已固化为 0 Token 配方 {}，底部指令栏输入即可零成本复跑", trigger),
            cx,
        );
    }

    /// 0 Token 本地确定性复跑已固化的 Python 配方（零网络出境、毫秒执行、产物与图表完整沉淀进星轨记录）
    pub(crate) fn execute_python_recipe_directly(
        &mut self,
        trigger: String,
        description: String,
        script: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());

        let turn_id = self.agent_turns.len() + 1;
        let turn_idx = self.agent_turns.len();
        self.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: format!("{}（0 Token 本地配方）", trigger),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: format!("正在本地 RustPython 沙箱中 0 Token 复跑配方 **{}**…", trigger),
            is_streaming: true,
            error: None,
            traces: vec![AgentStepTrace::running(
                format!("配方 · {}", trigger),
                description.clone(),
            )],
            execution_steps: vec![AgentExecutionStep {
                step_no: 1,
                tool_name: "run_python_workbench".into(),
                label: format!("0 Token 配方 · {}", trigger),
                risk: aurry_proto::ToolRiskLevel::L1Reversible,
                ok: true,
                is_running: true,
                detail: "本地沙箱执行中…".into(),
                elapsed_ms: None,
                input_code: Some(script.clone()),
                artifact: None,
                charts: Vec::new(),
            }],
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            airlock_badge: None,
        });
        self.selected_agent_turn = Some(turn_idx);
        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.agent_floating_bubble_open = true;
        }
        cx.notify();

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.python_running = true;
        self.python_started_at = Some(Instant::now());
        self.python_cancel_flag = Some(cancel_flag.clone());
        let op_id = self.begin_heavy_op(format!("正在运行配方 {}…", trigger), HeavyOpKind::Python, cx);

        let kernel = self.kernel.clone();
        let script_bg = script.clone();
        let cfg = PythonWorkbenchConfig {
            posture: aurry_proto::SecurityPosture::TrustedIntranet,
            approval_mode: self.snapshot.settings.llm_config.tool_approval_mode,
            local_trusted_context: true,
            timeout_secs: 0,
            max_bridge_calls: 0,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let k_for_py = kernel.clone();
        let _ = std::thread::Builder::new()
            .name("aurry-py-recipe-runner".into())
            .spawn(move || {
                let res = run_workbench_script_cancellable(
                    &script_bg,
                    k_for_py,
                    cfg,
                    Some(cancel_flag),
                );
                let _ = tx.send(res);
            });

        self.python_task = Some(cx.spawn_in(window, async move |this, cx| {
            match rx.await {
                Ok(res) => {
                    let next_snap = if res.as_ref().is_ok_and(|o| o.snapshot_mutated) {
                        kernel.snapshot().await.ok()
                    } else {
                        None
                    };
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.python_running = false;
                        this.python_started_at = None;
                        this.python_cancel_flag = None;
                        this.end_heavy_op(op_id, cx);
                        match res {
                        Ok(out) => {
                            let action_summaries: Vec<String> = out
                                .actions
                                .iter()
                                .map(|a| format!("[{}] {}", a.op, a.summary))
                                .collect();
                            let mut reply_lines = vec![format!(
                                "已完成 0 Token 本地配方 **{}**（耗时 **{}ms**，共 {} 项桥接动作）。",
                                trigger,
                                out.elapsed_ms,
                                out.actions.len()
                            )];
                            if !out.created_tables.is_empty() {
                                let tbls = out
                                    .created_tables
                                    .iter()
                                    .map(|(n, r)| format!("`{}`（{}）", n, format_cn_rows(*r)))
                                    .collect::<Vec<_>>()
                                    .join("、");
                                reply_lines.push(format!("- **物化新表**：{}", tbls));
                            }
                            if !out.exported_files.is_empty() {
                                reply_lines.push(format!(
                                    "- **导出交付**：{}",
                                    out.exported_files.join("、")
                                ));
                            }
                            if !out.charts.is_empty() {
                                reply_lines.push(format!(
                                    "- **生成图表**：{} 张（已在右侧过程面板渲染）",
                                    out.charts.len()
                                ));
                            }
                            if let Some(ref sm) = out.summary_markdown {
                                reply_lines.push(String::new());
                                reply_lines.push(sm.clone());
                            }
                            if !out.stdout_log.trim().is_empty() {
                                reply_lines.push(format!(
                                    "\n```text\n{}\n```",
                                    out.stdout_log.trim()
                                ));
                            }

                            let art = AgentArtifact::PythonWorkbenchResult {
                                title: trigger.clone(),
                                script: script.clone(),
                                action_summaries,
                                created_tables: out.created_tables,
                                exported_files: out.exported_files,
                                headers: out.preview_headers,
                                sample_rows: out.preview_rows,
                                total_rows: out.preview_total_rows,
                                stdout_log: out.stdout_log,
                                tainted_secret_columns: out.tainted_secret_columns,
                                elapsed_ms: out.elapsed_ms,
                            };
                            let last_chart = out.charts.last().cloned();
                            if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                t.is_streaming = false;
                                t.response = reply_lines.join("\n");
                                t.traces = vec![AgentStepTrace::done_tool(
                                    format!("0 Token 配方 · {}", trigger),
                                    format!("{} 项动作 · {}ms", out.actions.len(), out.elapsed_ms),
                                    aurry_proto::ToolRiskLevel::L1Reversible,
                                    out.elapsed_ms,
                                )];
                                if let Some(st) = t.execution_steps.first_mut() {
                                    st.is_running = false;
                                    st.ok = true;
                                    st.elapsed_ms = Some(out.elapsed_ms);
                                    st.detail = format!(
                                        "0 Token 复跑成功 · {} 项动作",
                                        out.actions.len()
                                    );
                                    st.artifact = Some(art.clone());
                                    st.charts = out.charts;
                                }
                                t.artifact = Some(art);
                                t.chart = last_chart;
                                t.pending_l2 = out.pending_l2_approval;
                            }
                            this.agent_right_tab = AgentRightTab::Artifacts;
                            if let Some(snap) = next_snap {
                                *this.completion_items_shared.lock() = snap.completions.clone();
                                this.reset_sheet_viewport(snap.sheet_page.as_ref(), cx);
                                this.snapshot = snap;
                            }
                            this.show_ephemeral_toast(
                                format!("0 Token 配方 {} 复跑完成（{}ms）", trigger, out.elapsed_ms),
                                cx,
                            );
                        }
                        Err(e) => {
                            let msg = format!("{}", e);
                            if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                t.is_streaming = false;
                                t.error = Some(msg.clone());
                                t.response = format!("配方 **{}** 本地复跑出错：{}", trigger, msg);
                                t.traces = vec![AgentStepTrace::error(
                                    format!("0 Token 配方 · {}", trigger),
                                    msg.clone(),
                                )];
                                if let Some(st) = t.execution_steps.first_mut() {
                                    st.is_running = false;
                                    st.ok = false;
                                    st.detail = msg;
                                }
                            }
                            }
                        }
                        this.persist_active_agent_session();
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.python_running = false;
                        this.python_started_at = None;
                        this.python_cancel_flag = None;
                        this.end_heavy_op(op_id, cx);
                        if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                            t.is_streaming = false;
                            t.error = Some("Python 沙箱通道意外中断".into());
                        }
                        cx.notify();
                    });
                }
            }
        }));
    }

    /// 无损切换至悬浮会话清单中的指定历史星轨（同步持久化切换前会话）
    pub(crate) fn switch_to_agent_session(&mut self, target_id: usize, cx: &mut Context<Self>) {
        self.stop_active_agent_stream(cx);
        let Some(pos) = self.agent_sessions.iter().position(|s| s.id == target_id) else {
            return;
        };
        let target = self.agent_sessions.remove(pos);
        // 把当前正在进行的非空会话归档回历史列表并落盘，实现双向无缝来回切
        if !self.agent_turns.is_empty() {
            self.persist_active_agent_session();
            let title = self
                .agent_turns
                .first()
                .map(|t| {
                    let s: String = t.prompt.chars().take(28).collect();
                    if t.prompt.chars().count() > 28 {
                        format!("{}…", s)
                    } else {
                        s
                    }
                })
                .unwrap_or_else(|| "历史星轨对话".to_string());
            let updated_label = self
                .agent_turns
                .last()
                .map(|t| t.timestamp_label.clone())
                .unwrap_or_default();
            let sid = self.next_agent_session_id;
            self.next_agent_session_id = self.next_agent_session_id.wrapping_add(1);
            let prev_turns = std::mem::take(&mut self.agent_turns);
            let prev_state = std::mem::replace(
                &mut self.agent_session_state,
                target.session_state.clone(),
            );
            let prev_uid =
                std::mem::replace(&mut self.active_agent_session_uid, target.session_uid);
            let prev_ws_key =
                std::mem::replace(&mut self.active_agent_session_ws_key, target.workspace_key);
            let prev_ws_label = std::mem::replace(
                &mut self.active_agent_session_ws_label,
                target.workspace_label,
            );
            self.agent_sessions.push(AgentSessionRecord {
                id: sid,
                session_uid: prev_uid,
                workspace_key: prev_ws_key,
                workspace_label: prev_ws_label,
                title,
                updated_label,
                turns: prev_turns,
                session_state: prev_state,
            });
        } else {
            self.active_agent_session_uid = target.session_uid;
            self.active_agent_session_ws_key = target.workspace_key;
            self.active_agent_session_ws_label = target.workspace_label;
            self.agent_session_state = target.session_state;
        }
        self.agent_turns = target.turns;
        self.selected_agent_turn = self.agent_turns.len().checked_sub(1);
        self.agent_thinking_expanded.clear();
        self.selected_artifact_step.clear();
        self.agent_session_menu_open = false;
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        self.agent_scroll_handle.scroll_to_bottom();
        self.persist_active_agent_session();
        cx.notify();
    }

    /// 响应 `ask_user` 挂起决策卡片：记录已选方案并通过 oneshot 频道瞬间唤醒后台 Agent
    pub(crate) fn answer_pending_user_decision(
        &mut self,
        turn_idx: usize,
        choice: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn) = self.agent_turns.get_mut(turn_idx)
            && let Some(ref mut dec) = turn.pending_decision
            && dec.answered_choice.is_none()
        {
            dec.answered_choice = Some(choice.clone());
            if let Some(tx) = dec.reply_tx.lock().take() {
                let _ = tx.send(choice);
            }
            self.persist_active_agent_session();
            cx.notify();
        }
    }

    /// 随时毫秒级中止正在流式输出的 Agent 推理（同步打断 `agent_conn` 以及 Agent 占用的 `write_conn`，持久化已生成内容）
    pub(crate) fn stop_active_agent_stream(&mut self, cx: &mut Context<Self>) {
        self.agent_task = None;
        self.agent_stream_ticker_task = None;
        self.agent_turn_started_at = None;
        if let Some(flag) = self.agent_streaming_cancel.take() {
            flag.store(true, Ordering::Relaxed);
            self.kernel.interrupt_agent();
            if self.kernel.is_agent_write_active() {
                self.kernel.interrupt_write();
            }
        }
        let mut stopped_any = false;
        if let Some(last) = self.agent_turns.last_mut()
            && last.is_streaming
        {
            last.is_streaming = false;
            stopped_any = true;
            if last.response.trim().is_empty() {
                last.response = "已按要求中止本轮生成。".into();
            }
        }
        if stopped_any {
            self.persist_active_agent_session();
        }
        cx.notify();
    }

    /// 启动一轮真实流式 AI-Native Agent Harness 闭环（含完整多轮大脑记忆、会话级空气锁、同权工具与界面实时联动）
    pub(crate) fn launch_streaming_agent_turn(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_active_agent_stream(cx);

        let focus = self.build_focus_context();

        let turn_id = self.agent_turns.len() + 1;
        let turn_idx = self.agent_turns.len();
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());
        self.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: prompt.clone(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: String::new(),
            is_streaming: true,
            error: None,
            traces: Vec::new(),
            execution_steps: Vec::new(),
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            airlock_badge: None,
        });
        self.selected_agent_turn = Some(turn_idx);
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        self.hud_reply_auto_follow = true;
        self.agent_scroll_handle.scroll_to_bottom();
        self.hud_reply_scroll_handle.scroll_to_bottom();
        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.agent_floating_bubble_open = true;
        }

        let (mut rx, cancel) = self.agent_runtime.spawn_agent_turn(
            prompt,
            focus,
            self.agent_session_state.clone(),
            self.kernel.clone(),
        );
        self.agent_streaming_cancel = Some(cancel);
        self.agent_turn_started_at = Some(Instant::now());
        // 轻量 1s 计时器：仅在流式推理/深度思考期间活跃，让慢思考模型（如 gpt-5 / o3）实时显示秒表，绝不让用户误判卡死
        self.agent_stream_ticker_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(1))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        let running = this.agent_streaming_cancel.is_some();
                        if running {
                            cx.notify();
                        }
                        running
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        }));
        cx.notify();

        let kernel_for_snap = self.kernel.clone();
        self.agent_task = Some(cx.spawn_in(window, async move |this, cx| {
            // 统一并发宪章：使用 tokio::sync::mpsc 事件驱动 `.await`（0 空转轮询），并在收到首条事件后合批排空
            while let Some(first_ev) = rx.recv().await {
                let mut batch = vec![first_ev];
                while let Ok(ev) = rx.try_recv() {
                    batch.push(ev);
                }
                let disconnected = false;

                if !batch.is_empty() {
                    let mut finished_turn = false;
                    let mut refresh_snap_async = false;
                    let _ = this.update_in(cx, |this, _window, cx| {
                        let mut needs_snap_refresh = false;
                        let mut stream_grew = false;
                        for ev in batch {
                            match ev {
                                AgentEvent::ThinkingDelta(delta) => {
                                    stream_grew = true;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.thinking.push_str(&delta);
                                    }
                                }
                                AgentEvent::ContentDelta(delta) => {
                                    stream_grew = true;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.response.push_str(&delta);
                                    }
                                }
                                AgentEvent::ToolStarted {
                                    name,
                                    risk,
                                    label,
                                    input_code,
                                } => {
                                    stream_grew = true;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.traces.push(AgentStepTrace::running(
                                            label.clone(),
                                            "执行中…",
                                        ));
                                        let step_no = t.execution_steps.len() + 1;
                                        t.execution_steps.push(AgentExecutionStep {
                                            step_no,
                                            tool_name: name,
                                            label,
                                            risk,
                                            ok: true,
                                            is_running: true,
                                            detail: "执行中…".into(),
                                            elapsed_ms: None,
                                            input_code,
                                            artifact: None,
                                            charts: Vec::new(),
                                        });
                                    }
                                }
                                AgentEvent::ToolFinished {
                                    name,
                                    risk,
                                    ok,
                                    label,
                                    detail,
                                    elapsed_ms,
                                    snapshot_mutated,
                                    input_code,
                                } => {
                                    stream_grew = true;
                                    if snapshot_mutated {
                                        needs_snap_refresh = true;
                                    }
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        let next_tr = if ok {
                                            AgentStepTrace::done_tool(
                                                label.clone(),
                                                detail.clone(),
                                                risk,
                                                elapsed_ms,
                                            )
                                        } else {
                                            AgentStepTrace::error(label.clone(), detail.clone())
                                        };
                                        if let Some(last_running) = t
                                            .traces
                                            .iter_mut()
                                            .rev()
                                            .find(|tr| {
                                                tr.status == crate::agent_view::TraceStatus::Running
                                            })
                                        {
                                            *last_running = next_tr;
                                        } else {
                                            t.traces.push(next_tr);
                                        }

                                        if let Some(step) = t
                                            .execution_steps
                                            .iter_mut()
                                            .rev()
                                            .find(|s| s.is_running)
                                        {
                                            step.tool_name = name;
                                            step.label = label;
                                            step.risk = risk;
                                            step.ok = ok;
                                            step.is_running = false;
                                            step.detail = detail;
                                            step.elapsed_ms = Some(elapsed_ms);
                                            if step.input_code.is_none() {
                                                step.input_code = input_code;
                                            }
                                        } else {
                                            let step_no = t.execution_steps.len() + 1;
                                            t.execution_steps.push(AgentExecutionStep {
                                                step_no,
                                                tool_name: name,
                                                label,
                                                risk,
                                                ok,
                                                is_running: false,
                                                detail,
                                                elapsed_ms: Some(elapsed_ms),
                                                input_code,
                                                artifact: None,
                                                charts: Vec::new(),
                                            });
                                        }
                                    }
                                }
                                AgentEvent::NeedUserDecision { request, reply_tx } => {
                                    stream_grew = true;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.pending_decision = Some(PendingUserDecision {
                                            request,
                                            reply_tx,
                                            answered_choice: None,
                                        });
                                    }
                                }
                                AgentEvent::ArtifactReady(art) => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        let mapped = match art {
                                            AgentArtifactPayload::SqlResult {
                                                sql,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                elapsed_ms,
                                            } => AgentArtifact::SqlResult {
                                                sql,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                elapsed_ms,
                                            },
                                            AgentArtifactPayload::PythonCleanResult {
                                                table_name,
                                                script,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                elapsed_ms,
                                            } => AgentArtifact::PythonCleanResult {
                                                table_name,
                                                script,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                elapsed_ms,
                                            },
                                            AgentArtifactPayload::PythonWorkbenchResult {
                                                title,
                                                script,
                                                action_summaries,
                                                created_tables,
                                                exported_files,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                tainted_secret_columns,
                                                elapsed_ms,
                                            } => AgentArtifact::PythonWorkbenchResult {
                                                title,
                                                script,
                                                action_summaries,
                                                created_tables,
                                                exported_files,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                tainted_secret_columns,
                                                elapsed_ms,
                                            },
                                        };
                                        // 完整归档到对应执行步骤，绝不覆盖前序步骤的中间产物！
                                        if let Some(step) = t
                                            .execution_steps
                                            .iter_mut()
                                            .rev()
                                            .find(|s| s.artifact.is_none())
                                        {
                                            step.artifact = Some(mapped.clone());
                                        } else {
                                            let step_no = t.execution_steps.len() + 1;
                                            let (tool_name, label, input_code, elapsed) =
                                                match &mapped {
                                                    AgentArtifact::SqlResult {
                                                        sql,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "execute_sql".to_string(),
                                                        "DuckDB SQL 产物".to_string(),
                                                        Some(sql.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                    AgentArtifact::PythonCleanResult {
                                                        table_name,
                                                        script,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "run_python_cleaning".to_string(),
                                                        format!("Python 清洗 → {}", table_name),
                                                        Some(script.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                    AgentArtifact::PythonWorkbenchResult {
                                                        title,
                                                        script,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "run_python_workbench".to_string(),
                                                        format!("Python 剧本 · {}", title),
                                                        Some(script.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                };
                                            t.execution_steps.push(AgentExecutionStep {
                                                step_no,
                                                tool_name,
                                                label,
                                                risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                                                ok: true,
                                                is_running: false,
                                                detail: "已生成产物".into(),
                                                elapsed_ms: elapsed,
                                                input_code,
                                                artifact: Some(mapped.clone()),
                                                charts: Vec::new(),
                                            });
                                        }
                                        t.artifact = Some(mapped);
                                        this.agent_right_tab = AgentRightTab::Artifacts;
                                    }
                                }
                                AgentEvent::ContextLensReady(lens) => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.context_lens = Some(lens);
                                    }
                                }
                                AgentEvent::ChartReady(spec) => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        // 挂载到最新执行步骤，支持单步 Python 剧本连续产出多张交互图表！
                                        if let Some(step) = t.execution_steps.last_mut() {
                                            step.charts.push(spec.clone());
                                        }
                                        t.chart = Some(spec);
                                        this.agent_right_tab = AgentRightTab::Artifacts;
                                    }
                                }
                                AgentEvent::AirlockDiffReady(diff) => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.airlock_diff = Some(diff.clone());
                                    }
                                    if this.session_airlock_diffs.len() >= 40 {
                                        this.session_airlock_diffs.remove(0);
                                    }
                                    this.session_airlock_diffs
                                        .push((format!("turn-{}", turn_id), diff));
                                }
                                AgentEvent::PendingL2Approval {
                                    table_name,
                                    summary,
                                    affected_rows,
                                } => {
                                    needs_snap_refresh = true;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.pending_l2 = Some((table_name, summary, affected_rows));
                                    }
                                }
                                AgentEvent::AirlockSummary {
                                    fpe_count,
                                    entity_count,
                                    posture,
                                } => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.airlock_badge = Some((fpe_count, entity_count, posture));
                                    }
                                }
                                AgentEvent::InlineTweaks(tweaks) => {
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.tweaks.extend(tweaks);
                                    }
                                }
                                AgentEvent::Finished { final_response } => {
                                    finished_turn = true;
                                    stream_grew = true;
                                    needs_snap_refresh = true;
                                    this.agent_streaming_cancel = None;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.is_streaming = false;
                                        if t.response.trim().is_empty()
                                            && !final_response.trim().is_empty()
                                        {
                                            t.response = final_response;
                                        }
                                    }
                                }
                                AgentEvent::Error(err_msg) => {
                                    finished_turn = true;
                                    stream_grew = true;
                                    needs_snap_refresh = true;
                                    this.agent_streaming_cancel = None;
                                    if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                                        t.is_streaming = false;
                                        t.error = Some(err_msg);
                                    }
                                }
                            }
                        }

                        if stream_grew {
                            if this.agent_auto_follow {
                                let max_y = f32::from(this.agent_scroll_handle.max_offset().y);
                                let off_y = f32::from(this.agent_scroll_handle.offset().y);
                                if max_y > 1.0 && (max_y + off_y).abs() > 2.0 {
                                    this.agent_scroll_handle.scroll_to_bottom();
                                } else if max_y > 1.0 {
                                    this.agent_scroll_handle.scroll_to_bottom();
                                }
                            }
                            if this.hud_reply_auto_follow {
                                this.hud_reply_scroll_handle.scroll_to_bottom();
                            }
                        }

                        if needs_snap_refresh {
                            refresh_snap_async = true;
                        }
                        cx.notify();
                    });

                    // 统一并发宪章：快照刷新放入独立结构化槽位 `agent_snap_refresh_task`，
                    // 绝不在 `rx.recv().await` 流式吐字主循环内串行 `.await`，确保工具刚执行完下一批正文零阻塞吐字！
                    if refresh_snap_async {
                        let k_snap = kernel_for_snap.clone();
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.agent_snap_refresh_task = Some(cx.spawn_in(
                                window,
                                async move |this, cx| {
                                    if let Ok(mut snap) = k_snap.snapshot().await {
                                        let _ = this.update_in(cx, |this, window, cx| {
                                            let cur_stage = this.snapshot.stage.clone();
                                            if snap.pending_mutation.is_none() {
                                                snap.stage = cur_stage;
                                            }
                                            if matches!(
                                                snap.stage,
                                                SpatialStage::Folio
                                                    | SpatialStage::Sheet
                                                    | SpatialStage::ImportStaging
                                            ) {
                                                this.base_stage = snap.stage.clone();
                                            }
                                            Self::sync_gpui_theme(&snap.settings, cx);
                                            *this.completion_items_shared.lock() =
                                                snap.completions.clone();
                                            this.reset_sheet_viewport(
                                                snap.sheet_page.as_ref(),
                                                cx,
                                            );
                                            if let Some(ref page) = snap.sheet_page {
                                                let sql_copy = page.sql.clone();
                                                this.sql_editor.update(cx, |ed, cx| {
                                                    ed.set_value(sql_copy, window, cx);
                                                });
                                            }
                                            this.snapshot = snap;
                                            cx.notify();
                                        });
                                    }
                                },
                            ));
                        });
                    }

                    if finished_turn {
                        break;
                    }
                }

                if disconnected {
                    break;
                }

                // 75ms 平滑批处理节流（~13.3 FPS 稳态流式排版，杜绝高频 Markdown 重排抖动）
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
            }

            let _ = this.update_in(cx, |this, _, cx| {
                this.agent_streaming_cancel = None;
                this.agent_stream_ticker_task = None;
                this.agent_turn_started_at = None;
                if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                    t.is_streaming = false;
                }
                this.persist_active_agent_session();
                cx.notify();
            });
        }));
    }

    /// 在智能输入框直接输入 SQL / 统计摘要时的单任务异步快路（零双次 apply_action 互杀、正确核销顶栏计时器、等待真实结果后再写入对话卡）
    fn execute_omni_sql_async(
        &mut self,
        sql: String,
        summary_tag: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stay_in_agent = self.snapshot.stage == SpatialStage::AgentSpace;
        let heavy_label = if sql.trim_start().to_ascii_uppercase().starts_with("CREATE ") {
            "正在物化建表…"
        } else {
            "正在执行 SQL…"
        };
        let op_id = self.begin_heavy_op(heavy_label, HeavyOpKind::Write, cx);

        let turn_id = self.agent_turns.len() + 1;
        let turn_idx = self.agent_turns.len();
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());

        self.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: sql.clone(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: String::new(),
            is_streaming: true,
            error: None,
            traces: vec![AgentStepTrace::running("本地 SQL 执行", "DuckDB 执行中…")],
            execution_steps: Vec::new(),
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            airlock_badge: None,
        });
        self.selected_agent_turn = Some(turn_idx);
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        self.agent_scroll_handle.scroll_to_bottom();
        cx.notify();

        let kernel = self.kernel.clone();
        let sql_run = sql.clone();
        self.action_seq = self.action_seq.wrapping_add(1);
        let seq = self.action_seq;
        self.action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = kernel
                .call(move |k| {
                    k.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: sql_run,
                            summary_tag,
                        },
                        "智能助手",
                    )?;
                    let mut snap = k.snapshot()?;
                    if stay_in_agent && snap.pending_mutation.is_none() {
                        let _ = k.dispatch(
                            WorkbenchAction::SwitchStage(SpatialStage::AgentSpace),
                            "智能助手",
                        );
                        snap.stage = SpatialStage::AgentSpace;
                    }
                    Ok::<_, anyhow::Error>(snap)
                })
                .await
                .and_then(|r| r);

            let _ = this.update_in(cx, |this, window, cx| {
                this.end_heavy_op(op_id, cx);
                match res {
                    Ok(snap) => {
                        let mut traces = Vec::new();
                        let mut artifact = None;
                        let mut pending_l2 = None;
                        let reply: String;
                        if let Some(ref mp) = snap.pending_mutation {
                            traces.push(AgentStepTrace::done(
                                "L2 护栏预演",
                                format!("{} 行变更待审阅", mp.affected_rows),
                            ));
                            pending_l2 = Some((
                                mp.target_table.name.clone(),
                                "原地数据变更预演".into(),
                                mp.affected_rows,
                            ));
                            artifact = Some(AgentArtifact::SqlResult {
                                sql: sql.clone(),
                                headers: mp.columns.iter().map(|c| c.name.clone()).collect(),
                                sample_rows: Vec::new(),
                                total_rows: mp.affected_rows,
                                elapsed_ms: mp.elapsed_ms,
                            });
                            reply = format!(
                                "已拦截修改并生成 {} 行差异预演，请核对后决定是否生效。",
                                mp.affected_rows
                            );
                        } else if let Some(ref p) = snap.sheet_page {
                            traces.push(AgentStepTrace::done(
                                "执行完成",
                                format!("{} · {} 毫秒", format_cn_rows(p.total_rows), p.elapsed_ms),
                            ));
                            let sample_rows: Vec<Vec<String>> = p
                                .rows
                                .iter()
                                .take(8)
                                .map(|r| {
                                    r.iter()
                                        .take(6)
                                        .map(|c| c.clone().unwrap_or_else(|| "空".into()))
                                        .collect()
                                })
                                .collect();
                            artifact = Some(AgentArtifact::SqlResult {
                                sql: sql.clone(),
                                headers: p.columns.iter().take(6).map(|c| c.name.clone()).collect(),
                                sample_rows,
                                total_rows: p.total_rows,
                                elapsed_ms: p.elapsed_ms,
                            });
                            reply = format!(
                                "查询完成，共 {}（耗时 {} 毫秒）。",
                                format_cn_rows(p.total_rows),
                                p.elapsed_ms
                            );
                        } else {
                            traces.push(AgentStepTrace::done("执行完成", "语句已生效"));
                            reply = "SQL 语句已执行完成。".into();
                        }

                        let chart = artifact.as_ref().and_then(|a| match a {
                            AgentArtifact::SqlResult {
                                headers,
                                sample_rows,
                                ..
                            } => infer_chart_spec_from_table("查询结果可视化", headers, sample_rows),
                            _ => None,
                        });
                        if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                            t.is_streaming = false;
                            t.response = reply.clone();
                            t.traces = traces;
                            t.pending_l2 = pending_l2;
                            if let Some(ref art) = artifact {
                                let elapsed_ms = match art {
                                    AgentArtifact::SqlResult { elapsed_ms, .. } => Some(*elapsed_ms),
                                    _ => None,
                                };
                                t.execution_steps = vec![AgentExecutionStep {
                                    step_no: 1,
                                    tool_name: "execute_sql".into(),
                                    label: "本地 SQL 极速执行".into(),
                                    risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                                    ok: true,
                                    is_running: false,
                                    detail: reply.clone(),
                                    elapsed_ms,
                                    input_code: Some(sql.clone()),
                                    artifact: Some(art.clone()),
                                    charts: chart.clone().into_iter().collect(),
                                }];
                            }
                            t.artifact = artifact;
                            t.chart = chart;
                        }
                        if this.action_seq == seq {
                            this.finish_apply_action(
                                Ok(snap),
                                true,
                                false,
                                true,
                                false,
                                false,
                                true,
                                window,
                                cx,
                            );
                        }
                        if !stay_in_agent {
                            this.show_ephemeral_toast(reply, cx);
                        }
                        this.persist_active_agent_session();
                        cx.notify();
                    }
                    Err(e) => {
                        let msg = format!("{}", e);
                        if let Some(t) = this.agent_turns.get_mut(turn_idx) {
                            t.is_streaming = false;
                            t.error = Some(msg.clone());
                            t.response = format!("SQL 执行失败：{}", msg);
                            t.traces = vec![AgentStepTrace::error("执行失败", msg.clone())];
                        }
                        this.show_ephemeral_toast(format!("SQL 执行失败：{}", msg), cx);
                        this.persist_active_agent_session();
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(crate) fn handle_omni_submit(
        &mut self,
        raw_input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed_in = raw_input.trim();
        if trimmed_in.is_empty() {
            return;
        }

        // 若当前存在真实活跃的 `ask_user` 问询卡（reply_tx 仍存活），用户在智能对话框直接键入内容并回车即视为自定义答复，原地唤醒 Agent！
        if let Some((pending_idx, _)) = self
            .agent_turns
            .iter()
            .enumerate()
            .rev()
            .find(|(_, t)| {
                t.pending_decision.as_ref().is_some_and(|d| {
                    d.answered_choice.is_none() && d.reply_tx.lock().is_some()
                })
            })
        {
            self.answer_pending_user_decision(pending_idx, trimmed_in.to_string(), cx);
            return;
        }

        // 0. 个人 `/口令` 结晶自动展开：若为 0 Token Python 配方则直接本地毫秒复跑，绝不消耗云端 Token！
        let expanded_owned: String;
        let input: &str = if trimmed_in.starts_with('/') {
            let mut parts = trimmed_in.splitn(2, char::is_whitespace);
            let trig = parts.next().unwrap_or("");
            let extra = parts.next().unwrap_or("").trim();
            if let Some(skill) = self
                .snapshot
                .procedural_skills
                .iter()
                .find(|s| s.trigger.eq_ignore_ascii_case(trig))
                .cloned()
            {
                if skill.kind == aurry_proto::SkillKind::PythonRecipe {
                    self.execute_python_recipe_directly(
                        skill.trigger,
                        skill.description,
                        skill.prompt_template,
                        window,
                        cx,
                    );
                    return;
                }
                expanded_owned = if extra.is_empty() {
                    skill.prompt_template
                } else {
                    format!("{}（补充要求：{}）", skill.prompt_template, extra)
                };
                &expanded_owned
            } else {
                trimmed_in
            }
        } else {
            trimmed_in
        };

        let lower = input.to_ascii_lowercase();
        let mut traces: Vec<AgentStepTrace> = Vec::new();
        let artifact: Option<AgentArtifact> = None;
        let mut tweaks: Vec<InlineTweakSpan> = Vec::new();
        let pending_l2: Option<(String, String, u64)> = None;
        let reply: String;

        // 1. 10ms 零延迟本地快路（确定性高频指令，不浪费云端往返）
        if input == "载入示例" || input == "载入示例数据" || lower == "/demo" {
            self.apply_action(
                WorkbenchAction::SeedSampleAuditWorkspace,
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("载入示例", "3 张表 · 1.28 万行"));
            reply = "已载入中文示例数据集（共 3 张表）。".into();
        } else if input == "粘贴导入" || lower == "/paste" {
            self.import_from_clipboard(window, cx);
            traces.push(AgentStepTrace::done("剪贴板导入", "进入零向导预演"));
            reply = "已解析剪贴板表格数据并进入入库预演。".into();
        } else if input == "导入" || input == "导入文件" || lower == "/import" {
            self.pick_and_import_files(window, cx);
            traces.push(AgentStepTrace::done("打开导入选择器", "Excel / CSV / Parquet / JSON / ZIP"));
            reply = "已唤起文件选择框，选中表格或文件夹即可进入预览。".into();
        } else if self.snapshot.pending_mutation.is_some()
            && (input == "确认" || input == "确认生效" || input == "生效")
        {
            self.apply_action(WorkbenchAction::CommitPendingMutation, "智能助手", window, cx);
            traces.push(AgentStepTrace::done("提交修改", "已写入并留存会话撤回点"));
            reply = "预演变更已提交生效。".into();
        } else if input == "深色" || input == "切换深色" || lower == "/dark" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::ObsidianDark),
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("切换主题", "深空黑曜"));
            reply = "已切换至深空黑曜主题。".into();
        } else if input == "浅色" || input == "切换浅色" || lower == "/light" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::PaperLight),
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("切换主题", "极地钛白"));
            reply = "已切换至极地钛白主题。".into();
        } else if input == "撤回" || input == "找回" || input == "恢复" {
            if self.snapshot.pending_mutation.is_some() {
                self.apply_action(WorkbenchAction::CancelPendingMutation, "智能助手", window, cx);
                traces.push(AgentStepTrace::done("取消预演", "原表无损"));
                reply = "已取消当前修改预演。".into();
            } else if self.snapshot.can_undo_mutation {
                self.apply_action(WorkbenchAction::UndoLastMutation, "智能助手", window, cx);
                traces.push(AgentStepTrace::done("撤回变更", "已回滚至上一快照"));
                reply = "已无损撤回最近一次数据修改。".into();
            } else if self.snapshot.can_restore_deleted {
                self.apply_action(
                    WorkbenchAction::RestoreLastDeletedTable,
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("恢复数据表", "已还原"));
                reply = "已找回最近移除的数据表。".into();
            } else {
                traces.push(AgentStepTrace::info("无待撤回项", "当前没有可撤回的操作"));
                reply = "当前没有待撤回的操作。".into();
            }
        } else if [
            "select ",
            "with ",
            "create ",
            "insert ",
            "update ",
            "delete ",
            "alter ",
            "drop ",
            "summarize ",
            "describe ",
            "show ",
            "from ",
        ]
        .iter()
        .any(|kw| lower.starts_with(kw))
        {
            // 单次原子异步执行 SQL（不再连调两次 apply_action 互杀槽位，同时等待真实执行结果再落入对话卡）
            self.execute_omni_sql_async(input.to_string(), Some("智能查询".into()), window, cx);
            return;
        } else if let Some(tbl) = self.snapshot.focused_table.clone()
            && input == "生成统计摘要"
        {
            let sql = format!("SUMMARIZE SELECT * FROM {}", tbl.qualified_sql());
            self.execute_omni_sql_async(
                sql,
                Some(format!("{} 统计摘要", tbl.name)),
                window,
                cx,
            );
            return;
        } else if input.chars().count() <= 18
            && let Some(tbl) = self.snapshot.focused_table.clone()
            && let Some(col) = self.snapshot.sheet_page.as_ref().and_then(|p| {
                p.columns
                    .iter()
                    .find(|c| input.contains(&c.name))
                    .map(|c| c.name.clone())
            })
            && (input.contains("降序")
                || input.contains("升序")
                || input.contains("去重")
                || input.contains("分布统计"))
        {
            if input.contains("降序") {
                self.apply_action(
                    WorkbenchAction::SortByColumn {
                        column: col.clone(),
                        descending: true,
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("降序排列", &col));
                tweaks.push(InlineTweakSpan {
                    label: format!("排序 {}", col),
                    current_value: "降序".into(),
                    next_label: "改升序".into(),
                    rerun_prompt: format!("按{}升序", col),
                });
                reply = format!("已按「{}」降序排列。", col);
            } else if input.contains("升序") {
                self.apply_action(
                    WorkbenchAction::SortByColumn {
                        column: col.clone(),
                        descending: false,
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("升序排列", &col));
                tweaks.push(InlineTweakSpan {
                    label: format!("排序 {}", col),
                    current_value: "升序".into(),
                    next_label: "改降序".into(),
                    rerun_prompt: format!("按{}降序", col),
                });
                reply = format!("已按「{}」升序排列。", col);
            } else if input.contains("去重") {
                let qc = quote_ident(&col);
                let sql = format!("SELECT DISTINCT {} FROM {}", qc, tbl.qualified_sql());
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql,
                        summary_tag: Some(format!("{} 唯一值", col)),
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("唯一值提取", &col));
                reply = format!("已提取「{}」唯一值集合。", col);
            } else {
                self.request_column_profile(col.clone(), cx);
                traces.push(AgentStepTrace::done("列分布剖析", &col));
                reply = format!("已在右侧展开「{}」统计分布。", col);
            }
        } else {
            // 2. 全部自然语言分析、多步清洗、Python 沙箱、跨表对账、异常诊断 => 直通 M4 流式 Agent Harness！
            self.launch_streaming_agent_turn(input.to_string(), window, cx);
            return;
        }

        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());
        let chart = artifact.as_ref().and_then(|a| match a {
            AgentArtifact::SqlResult {
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table("查询结果可视化", headers, sample_rows),
            AgentArtifact::PythonCleanResult {
                table_name,
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table(table_name, headers, sample_rows),
            AgentArtifact::PythonWorkbenchResult {
                title,
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table(title, headers, sample_rows),
        });
        let has_art = artifact.is_some() || chart.is_some();
        let mut execution_steps = Vec::new();
        if artifact.is_some() || chart.is_some() {
            let (tool_name, label, input_code, elapsed_ms) = match &artifact {
                Some(AgentArtifact::SqlResult {
                    sql, elapsed_ms, ..
                }) => (
                    "execute_sql".to_string(),
                    "本地 SQL 极速执行".to_string(),
                    Some(sql.clone()),
                    Some(*elapsed_ms),
                ),
                Some(AgentArtifact::PythonCleanResult {
                    table_name,
                    script,
                    elapsed_ms,
                    ..
                }) => (
                    "run_python_cleaning".to_string(),
                    format!("Python 清洗 → {}", table_name),
                    Some(script.clone()),
                    Some(*elapsed_ms),
                ),
                Some(AgentArtifact::PythonWorkbenchResult {
                    title,
                    script,
                    elapsed_ms,
                    ..
                }) => (
                    "run_python_workbench".to_string(),
                    format!("Python 剧本 · {}", title),
                    Some(script.clone()),
                    Some(*elapsed_ms),
                ),
                None => (
                    "local_command".to_string(),
                    "本地分析任务".to_string(),
                    None,
                    None,
                ),
            };
            execution_steps.push(AgentExecutionStep {
                step_no: 1,
                tool_name,
                label,
                risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                ok: true,
                is_running: false,
                detail: reply.clone(),
                elapsed_ms,
                input_code,
                artifact: artifact.clone(),
                charts: chart.clone().into_iter().collect(),
            });
        }
        let turn = AgentTurnRecord {
            id: self.agent_turns.len() + 1,
            prompt: input.to_string(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: reply.clone(),
            is_streaming: false,
            error: None,
            traces,
            execution_steps,
            artifact,
            chart,
            context_lens: None,
            airlock_diff: None,
            tweaks,
            pending_l2,
            pending_decision: None,
            airlock_badge: None,
        };
        self.agent_turns.push(turn);
        self.selected_agent_turn = Some(self.agent_turns.len() - 1);
        self.persist_active_agent_session();
        if has_art {
            self.agent_right_tab = AgentRightTab::Artifacts;
        }
        self.agent_auto_follow = true;
        self.agent_scroll_show_bottom_pill = false;
        self.hud_reply_auto_follow = true;
        self.agent_scroll_handle.scroll_to_bottom();
        self.hud_reply_scroll_handle.scroll_to_bottom();

        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.show_ephemeral_toast(reply, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn pick_and_open_user_db(
        &mut self,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if create {
            let dir = dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let rx = cx.prompt_for_new_path(&dir, Some("工作库.duckdb"));
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(mut path))) = rx.await {
                    if path.extension().is_none() {
                        path.set_extension("duckdb");
                    }
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.apply_action(
                            WorkbenchAction::OpenUserDatabase { path, create: true },
                            "用户",
                            window,
                            cx,
                        );
                    });
                }
            })
            .detach();
        } else {
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("选择本地数据库文件".into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(paths))) = rx.await
                    && let Some(path) = paths.into_iter().next()
                {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.apply_action(
                            WorkbenchAction::OpenUserDatabase {
                                path,
                                create: false,
                            },
                            "用户",
                            window,
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn pick_and_save_memory_db(
        &mut self,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&dir, Some("未命名工作库.duckdb"));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut path))) = rx.await {
                if path.extension().is_none() {
                    path.set_extension("duckdb");
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    this.apply_action(
                        WorkbenchAction::SaveMemoryToUserDatabase { path },
                        "用户",
                        window,
                        cx,
                    );
                    if close_after {
                        *this.allow_immediate_close.lock() = true;
                        window.remove_window();
                    } else {
                        this.show_ephemeral_toast("已落盘保存为本地用户库", cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn pick_and_attach_external(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("选择一个或多个协同数据库（.duckdb / .sqlite）".into()),
        });
        let kernel = self.kernel.clone();
        self.action_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let res = kernel
                    .call(move |k| {
                        let mut mounted = 0usize;
                        let mut first_err: Option<String> = None;
                        for path in paths {
                            match k.dispatch(
                                WorkbenchAction::AttachExternalDatabase {
                                    path,
                                    alias: None,
                                    read_only: true,
                                },
                                "用户",
                            ) {
                                Ok(()) => mounted += 1,
                                Err(e) => {
                                    if first_err.is_none() {
                                        first_err = Some(e.to_string());
                                    }
                                }
                            }
                        }
                        if mounted == 0
                            && let Some(err) = first_err
                        {
                            anyhow::bail!("{}", err);
                        }
                        let snap = k.snapshot()?;
                        Ok::<_, anyhow::Error>((snap, mounted, first_err))
                    })
                    .await
                    .and_then(|inner| inner);

                let _ = this.update_in(cx, |this, window, cx| match res {
                    Ok((snap, mounted, partial_err)) => {
                        this.finish_apply_action(
                            Ok(snap),
                            false,
                            false,
                            false,
                            true,
                            false,
                            true,
                            window,
                            cx,
                        );
                        if let Some(err) = partial_err {
                            this.show_ephemeral_toast(
                                format!("已挂载 {} 个协同库（部分跳过：{}）", mounted, err),
                                cx,
                            );
                        } else if mounted == 1 {
                            this.show_ephemeral_toast(
                                "已挂载协同数据库（默认只读，可在左上角菜单一键切换读写）",
                                cx,
                            );
                        } else {
                            this.show_ephemeral_toast(
                                format!("已批量挂载 {} 个协同数据库", mounted),
                                cx,
                            );
                        }
                    }
                    Err(e) => {
                        this.show_ephemeral_toast(format!("挂载失败：{}", e), cx);
                    }
                });
            }
        }));
    }

    /// M3：唤起系统原生异步文件/目录选择器导入表格文件（零 rfd 崩溃风险）
    pub(crate) fn pick_and_import_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("选择要导入的 Excel / CSV / Parquet / JSON / ZIP 或文件夹".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.stage_selected_import_paths(paths, window, cx);
                });
            }
        })
        .detach();
    }

    /// M3：将剪贴板内容（Excel / WPS / 网页复制的表格）直接送入零向导预演区
    pub(crate) fn import_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            self.show_ephemeral_toast("剪贴板为空，请先复制表格数据", cx);
            return;
        };
        let Some(text) = item.text() else {
            self.show_ephemeral_toast("剪贴板中未检测到文本表格数据", cx);
            return;
        };
        self.apply_action(
            WorkbenchAction::StageClipboardText {
                text: text.to_string(),
                suggested_name: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// M3：异步后台解析暂存用户选定或拖入的文件列表（百万级表格不卡 UI）
    pub(crate) fn stage_selected_import_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_ephemeral_toast("正在解析表格文件并做智能体检…", cx);
        let op_id = self.begin_heavy_op("正在解析导入文件…", HeavyOpKind::Write, cx);
        let kernel = self.kernel.clone();
        self.action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = kernel
                .dispatch_and_snapshot(WorkbenchAction::StageImportFiles { paths }, "用户")
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.end_heavy_op(op_id, cx);
                match res {
                    Ok((snap, _pool)) => {
                        let table_cnt = snap
                            .import_session
                            .as_ref()
                            .map(|s| s.tables.len())
                            .unwrap_or(0);
                        let locked_cnt = snap
                            .import_session
                            .as_ref()
                            .map(|s| s.locked_files.len())
                            .unwrap_or(0);
                        if matches!(
                            snap.stage,
                            SpatialStage::Folio | SpatialStage::Sheet | SpatialStage::ImportStaging
                        ) {
                            this.base_stage = snap.stage.clone();
                        }
                        this.snapshot = snap;
                        this.db_menu_open = false;
                        this.export_popover_open = false;
                        this.folio_export_popover_open = false;
                        this.import_schema_popover_open = false;
                        this.sync_import_inputs_from_snapshot(window, cx);
                        if locked_cnt > 0 && table_cnt == 0 {
                            this.show_ephemeral_toast(
                                format!("检测到 {} 个加密表格，请输入打开口令", locked_cnt),
                                cx,
                            );
                        } else if table_cnt == 1 && locked_cnt == 0 {
                            this.show_ephemeral_toast("解析完成，可直接核对表名并点击「确认入库」", cx);
                        } else {
                            this.show_ephemeral_toast(
                                format!("已识别 {} 张待入库数据表", table_cnt),
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.show_ephemeral_toast(format!("导入解析受阻：{}", err), cx);
                    }
                }
            });
        }));
    }

    /// M3：唤起系统原生保存框，通过独立零写锁 `export_conn` 单遍流式导出当前查询/单表结果
    /// （支持 CSV/Parquet/JSON 原生 COPY 及 constant_memory XLSX，随时可点顶栏「停止」秒级中断）
    pub(crate) fn pick_and_export_query(
        &mut self,
        sql: String,
        default_stem: String,
        format: ExportFormat,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_popover_open = false;
        self.folio_export_popover_open = false;
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}.{}", default_stem, format.extension());
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();
        let focused_table = self.snapshot.focused_table.clone();

        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut target_path))) = rx.await {
                if target_path.extension().is_none() {
                    target_path.set_extension(format.extension());
                }
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在导出 {}…", format.short_name());
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!("正在流式导出 {}…（可随时点击右上角「停止」）", format.label_cn()),
                        cx,
                    );
                });

                let options = ExportOptions {
                    format,
                    csv_utf8_bom: true,
                    mask_secret_columns,
                    sheet_name: Some(default_stem.clone()),
                };
                let path_clone = target_path.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_query_independent(
                            &sql,
                            &path_clone,
                            &options,
                            focused_table.as_ref(),
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
                    }
                    match res {
                        Ok(receipt) => {
                            this.snapshot.last_export_receipt = Some(receipt.clone());
                            let fname = target_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("文件");
                            if format == ExportFormat::Xlsx && receipt.row_count >= 1_048_575 {
                                this.show_ephemeral_toast(
                                    format!(
                                        "已导出至「{}」（达 Excel 单表上限 104.8 万行，全量建议改用 Parquet/CSV）",
                                        fname
                                    ),
                                    cx,
                                );
                            } else {
                                this.show_ephemeral_toast(
                                    format!(
                                        "已导出 {} 至「{}」（{} 毫秒）",
                                        format_cn_rows(receipt.row_count),
                                        fname,
                                        receipt.elapsed_ms
                                    ),
                                    cx,
                                );
                            }
                            cx.notify();
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止导出任务", cx);
                            } else {
                                this.show_ephemeral_toast(format!("导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    /// M3：通过独立零写锁 `export_conn` 将多张选定表流式导出至同一份多 Sheet Excel 工作簿
    pub(crate) fn pick_and_export_tables_workbook(
        &mut self,
        tables: Vec<TableRef>,
        default_stem: String,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tables.is_empty() {
            return;
        }
        self.folio_export_popover_open = false;
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!("{}_导出.xlsx", default_stem);
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let kernel = self.kernel.clone();
        let tbl_count = tables.len();

        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut target_path))) = rx.await {
                if target_path.extension().is_none() {
                    target_path.set_extension("xlsx");
                }
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在导出 {} 张表…", tbl_count);
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!("正在将 {} 张表流式写入 Excel 工作簿…", tbl_count),
                        cx,
                    );
                });
                let path_clone = target_path.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_tables_workbook_independent(
                            &tables,
                            &path_clone,
                            mask_secret_columns,
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
                    }
                    match res {
                        Ok(receipt) => {
                            this.snapshot.last_export_receipt = Some(receipt.clone());
                            let fname = target_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("工作簿.xlsx");
                            this.show_ephemeral_toast(
                                format!(
                                    "已导出 {} 张表（共 {}）至「{}」（{} 毫秒）",
                                    tbl_count,
                                    format_cn_rows(receipt.row_count),
                                    fname,
                                    receipt.elapsed_ms
                                ),
                                cx,
                            );
                            cx.notify();
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止批量导出", cx);
                            } else {
                                this.show_ephemeral_toast(format!("批量导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    /// M3：通过独立零写锁 `export_conn` 将多张选定表分别流式导出至目标文件夹
    pub(crate) fn pick_and_export_tables_to_directory(
        &mut self,
        tables: Vec<TableRef>,
        format: ExportFormat,
        mask_secret_columns: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tables.is_empty() {
            return;
        }
        self.folio_export_popover_open = false;
        let tbl_count = tables.len();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                format!("选择导出 {} 张表（{}）的目标文件夹", tbl_count, format.short_name())
                    .into(),
            ),
        });
        let kernel = self.kernel.clone();

        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(target_dir) = paths.into_iter().next()
            {
                let mut op_id_opt = None;
                let _ = this.update_in(cx, |this, _, cx| {
                    let label = format!("正在批量导出 {}…", format.short_name());
                    op_id_opt = Some(this.begin_heavy_op(label, HeavyOpKind::Export, cx));
                    this.show_ephemeral_toast(
                        format!(
                            "正在将 {} 张表分别流式导出为 {}…",
                            tbl_count,
                            format.short_name()
                        ),
                        cx,
                    );
                });
                let dir_clone = target_dir.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        kernel.export_tables_to_directory_independent(
                            &tables,
                            &dir_clone,
                            format,
                            mask_secret_columns,
                        )
                    })
                    .await;

                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(op_id) = op_id_opt {
                        this.end_heavy_op(op_id, cx);
                    }
                    match res {
                        Ok(receipt) => {
                            this.snapshot.last_export_receipt = Some(receipt.clone());
                            let dname = target_dir
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("目标文件夹");
                            this.show_ephemeral_toast(
                                format!(
                                    "已导出 {} 张表（共 {}）至「{}」（{} 毫秒）",
                                    tbl_count,
                                    format_cn_rows(receipt.row_count),
                                    dname,
                                    receipt.elapsed_ms
                                ),
                                cx,
                            );
                            cx.notify();
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("INTERRUPT") || msg.contains("Interrupted") {
                                this.show_ephemeral_toast("已安全停止批量导出", cx);
                            } else {
                                this.show_ephemeral_toast(format!("批量导出失败：{}", msg), cx);
                            }
                        }
                    }
                });
            }
        }));
    }

    pub(crate) fn handle_external_file_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.external_drag_hover = false;
        let dropped: Vec<PathBuf> = paths.paths().to_vec();
        if dropped.is_empty() {
            cx.notify();
            return;
        }
        // 若拖入单个 .duckdb 数据库文件，直接打开用户库；否则全量送入 M3 零向导离线导入预演区！
        if dropped.len() == 1 {
            let first = &dropped[0];
            let ext = first
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "duckdb" | "db" | "ddb") {
                self.apply_action(
                    WorkbenchAction::OpenUserDatabase {
                        path: first.clone(),
                        create: false,
                    },
                    "用户",
                    window,
                    cx,
                );
                return;
            }
        }

        let importable: Vec<PathBuf> = dropped
            .into_iter()
            .filter(|p| p.is_dir() || is_supported_tabular_path(p))
            .collect();
        if importable.is_empty() {
            self.show_ephemeral_toast(
                "未识别到支持的格式（支持 Excel / CSV / Parquet / JSON / ZIP / .duckdb）",
                cx,
            );
            return;
        }
        self.stage_selected_import_paths(importable, window, cx);
    }

    /// 精密极简一体式顶栏（42px 均匀 1px 底边线，去掉干扰表头的居中蓝条）
    fn render_integrated_title_bar(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let inner: AnyElement = match self.snapshot.stage {
            SpatialStage::Folio => self.render_folio_titlebar_row(pal, ts, cx).into_any_element(),
            SpatialStage::Sheet => self.render_sheet_titlebar_row(pal, ts, cx).into_any_element(),
            SpatialStage::ImportStaging => {
                self.render_import_titlebar_row(pal, ts, cx).into_any_element()
            }
            SpatialStage::ExportStaging => {
                self.render_export_titlebar_row(pal, ts, cx).into_any_element()
            }
            SpatialStage::Control => self
                .render_control_titlebar_row(pal, ts, cx)
                .into_any_element(),
            SpatialStage::AgentSpace => self
                .render_agent_titlebar_row(pal, ts, cx)
                .into_any_element(),
        };

        TitleBar::new()
            .h(px(42.0))
            .pr(px(14.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .child(div().size_full().flex().items_center().child(inner))
    }

    /// 全屏拖拽文件时的整屏电光取景准星力场浮层（全中文）
    fn render_full_viewport_drop_field(&self, pal: InkPalette, ts: TypeScale) -> impl IntoElement {
        let corner_len = px(32.0);
        let corner_thick = px(2.5);
        div()
            .absolute()
            .inset_0()
            .bg(if pal.is_dark {
                rgba(0x050914D6)
            } else {
                rgba(0xF1F5F9D8)
            })
            .border_2()
            .border_color(pal.accent)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .top(px(22.0))
                    .left(px(22.0))
                    .w(corner_len)
                    .h(corner_len)
                    .border_t(corner_thick)
                    .border_l(corner_thick)
                    .border_color(pal.accent),
            )
            .child(
                div()
                    .absolute()
                    .top(px(22.0))
                    .right(px(22.0))
                    .w(corner_len)
                    .h(corner_len)
                    .border_t(corner_thick)
                    .border_r(corner_thick)
                    .border_color(pal.accent),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(22.0))
                    .left(px(22.0))
                    .w(corner_len)
                    .h(corner_len)
                    .border_b(corner_thick)
                    .border_l(corner_thick)
                    .border_color(pal.accent),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(22.0))
                    .right(px(22.0))
                    .w(corner_len)
                    .h(corner_len)
                    .border_b(corner_thick)
                    .border_r(corner_thick)
                    .border_color(pal.accent),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.0))
                    .child(
                        div()
                            .size(px(60.0))
                            .rounded(px(16.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent)
                            .shadow(pal.hud_glow_shadow(true))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(vec_icon(IconName::Orbit, 26.0, pal.accent)),
                    )
                    .child(
                        div()
                            .text_size(ts.title_lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("松手即可打开文件"),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.accent)
                            .child("支持 Excel (.xlsx/.xls) · CSV/TSV · Parquet · JSON · ZIP · .duckdb 或整文件夹"),
                    ),
            )
    }
}

impl Render for AurryWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = InkPalette::for_theme(self.snapshot.settings.theme);
        let ts = TypeScale::from_sizes(
            self.snapshot.settings.ui_font_size,
            self.snapshot.settings.editor_font_size,
        );

        let is_dragging_files = self.external_drag_hover && cx.has_active_drag();
        if !cx.has_active_drag() && self.external_drag_hover {
            self.external_drag_hover = false;
        }

        let title_bar = self
            .render_integrated_title_bar(pal, ts, cx)
            .into_any_element();
        let stage_body: AnyElement = match self.snapshot.stage {
            SpatialStage::Folio => self
                .render_folio_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::Sheet => self
                .render_sheet_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::ImportStaging => self
                .render_import_staging_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::ExportStaging => self
                .render_export_staging_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::Control => self
                .render_control_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::AgentSpace => self
                .render_agent_space_stage(pal, ts, window, cx)
                .into_any_element(),
        };

        div()
            .id("aurry-root-surface")
            .key_context("AurryWorkspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(pal.canvas)
            .text_color(pal.ink_primary)
            .text_size(ts.body)
            .on_drag_move::<ExternalPaths>(cx.listener(|this, _ev, _, cx| {
                if !this.external_drag_hover {
                    this.external_drag_hover = true;
                    cx.notify();
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_file_drop(paths, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusOmniInput, window, cx| {
                this.omni_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleAgentSpace, window, cx| {
                this.toggle_immersive_agent_mode(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSqlChamber, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet {
                    this.sql_pane_open = !this.sql_pane_open;
                    if this.sql_pane_open {
                        match this.code_chamber_mode {
                            CodeChamberMode::Sql => {
                                this.sql_editor.update(cx, |ed, cx| ed.focus(window, cx));
                            }
                            CodeChamberMode::Python => {
                                this.python_editor.update(cx, |ed, cx| ed.focus(window, cx));
                            }
                        }
                    }
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSqlComment, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet && this.sql_pane_open {
                    this.toggle_active_editor_comments(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenControlStage, window, cx| {
                this.toggle_preferences_stage(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RunActiveSql, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet && this.sql_pane_open {
                    this.run_active_code_editor(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionTsv, _window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet && this.selection_anchor.is_some() {
                    this.copy_selection_to_clipboard(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSheetSearch, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet
                    && this.snapshot.sheet_page.is_some()
                    && this.snapshot.pending_mutation.is_none()
                {
                    this.open_sheet_search(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EscapeBack, window, cx| {
                if this.close_confirm_open {
                    this.close_confirm_open = false;
                    cx.notify();
                } else if this.sheet_search_open || this.column_spotlight_open {
                    this.close_sheet_search(cx);
                } else if this.live_filter.as_ref().is_some_and(|lf| lf.scanning) {
                    this.stop_live_global_filter_keep_rows(cx);
                } else if this.agent_model_menu_open {
                    this.agent_model_menu_open = false;
                    cx.notify();
                } else if this.agent_session_menu_open {
                    this.agent_session_menu_open = false;
                    cx.notify();
                } else if this.agent_floating_bubble_open {
                    this.agent_floating_bubble_open = false;
                    cx.notify();
                } else if this.export_popover_open
                    || this.folio_export_popover_open
                    || this.import_schema_popover_open
                {
                    this.export_popover_open = false;
                    this.folio_export_popover_open = false;
                    this.import_schema_popover_open = false;
                    cx.notify();
                } else if this.font_picker_open {
                    this.font_picker_open = false;
                    cx.notify();
                } else if this.column_spotlight_open {
                    this.column_spotlight_open = false;
                    cx.notify();
                } else if this.open_filter_column.is_some() {
                    this.open_filter_column = None;
                    this.filter_error_msg = None;
                    cx.notify();
                } else if this.db_menu_open {
                    this.db_menu_open = false;
                    cx.notify();
                } else if this.column_profile.is_some() {
                    this.column_profile = None;
                    cx.notify();
                } else if this.snapshot.stage == SpatialStage::Sheet
                    && (this.highlighted_sheet_row.is_some()
                        || this.highlighted_sheet_col.is_some())
                {
                    this.highlighted_sheet_row = None;
                    this.highlighted_sheet_col = None;
                    cx.notify();
                } else if this.snapshot.pending_mutation.is_some() {
                    this.apply_action(
                        WorkbenchAction::CancelPendingMutation,
                        "用户",
                        window,
                        cx,
                    );
                } else if this.snapshot.stage == SpatialStage::ImportStaging {
                    this.apply_action(
                        WorkbenchAction::DiscardImportSession,
                        "用户",
                        window,
                        cx,
                    );
                } else if this.snapshot.stage == SpatialStage::ExportStaging {
                    this.apply_action(
                        WorkbenchAction::SwitchStage(SpatialStage::Folio),
                        "用户",
                        window,
                        cx,
                    );
                } else if this.snapshot.stage == SpatialStage::AgentSpace {
                    this.toggle_immersive_agent_mode(window, cx);
                } else if this.snapshot.stage == SpatialStage::Control {
                    this.toggle_preferences_stage(window, cx);
                } else if this.snapshot.stage == SpatialStage::Sheet {
                    this.apply_action(
                        WorkbenchAction::SwitchStage(SpatialStage::Folio),
                        "用户",
                        window,
                        cx,
                    );
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((ref col_name, start_x, start_w)) = this.resizing_col {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resizing_col = None;
                        return;
                    }
                    let delta = f32::from(ev.position.x) - start_x;
                    this.col_widths
                        .insert(col_name.clone(), (start_w + delta).clamp(84.0, 580.0));
                    this.sheet_cached_col_widths_epoch = 0;
                    cx.notify();
                } else if let Some(grab_offset_y) = this.sheet_vscroll_dragging {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.sheet_vscroll_dragging = None;
                        return;
                    }
                    this.drag_sheet_vscroll_to_mouse_y(f32::from(ev.position.y), grab_offset_y, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let mut changed = false;
                    if this.resizing_col.take().is_some() {
                        changed = true;
                    }
                    if this.sheet_vscroll_dragging.take().is_some() {
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }),
            )
            // 1. 一体化 42px 精密顶栏（无干扰蓝线）
            .child(title_bar)
            // 2. 全屏主内容空间
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(stage_body),
            )
            // 3. 永驻科幻单行/多行悬浮指令舱（内嵌沉浸模式切换，并在表格态抬高避让底部横向滚动条）
            .child(self.render_floating_agent_hud(pal, ts, window, cx))
            // 4. 数据库切换面板
            .when(self.db_menu_open, |el| {
                el.child(self.render_db_switcher_sheet(pal, ts, window, cx))
            })
            // 5. 全屏拖拽文件力场响应
            .when(is_dragging_files, |el| {
                el.child(self.render_full_viewport_drop_field(pal, ts))
            })
            // 6. 内存库非空退出的全屏暗场谢幕页
            .when(self.close_confirm_open, |el| {
                el.child(self.render_powerdown_curtain(pal, ts, window, cx))
            })
    }
}
