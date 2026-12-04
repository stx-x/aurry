use std::path::PathBuf;
use serde::{Deserialize, Serialize};

/// 数据载体唯一边界：纯内存工作台（关闭即清零） vs 显式路径用户库
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceKind {
    /// 纯内存库 (`:memory:`)，关闭软件固定 100% 清零无残留
    InMemory,
    /// 用户显式创建或打开的持久化 `.duckdb` 文件
    UserFile(PathBuf),
}

impl WorkspaceKind {
    pub fn is_in_memory(&self) -> bool {
        matches!(self, Self::InMemory)
    }

    pub fn display_title(&self) -> String {
        match self {
            Self::InMemory => "内存工作台".to_string(),
            Self::UserFile(path) => path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名库")
                .to_string(),
        }
    }

    pub fn path_str(&self) -> Option<String> {
        match self {
            Self::InMemory => None,
            Self::UserFile(p) => Some(p.to_string_lossy().into_owned()),
        }
    }
}

/// 字段敏感分级（铁闸二）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensitivityLevel {
    /// 公开统计列
    Public,
    /// 敏感业务列（如金额、编号）
    Sensitive,
    /// 核心涉密/PII 列（姓名、身份证、信用代码、手机、银行卡、住址等）
    Secret,
}

impl SensitivityLevel {
    pub fn cycle_next(self) -> Self {
        match self {
            Self::Public => Self::Sensitive,
            Self::Sensitive => Self::Secret,
            Self::Secret => Self::Public,
        }
    }

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Public => "公开",
            Self::Sensitive => "敏感",
            Self::Secret => "涉密",
        }
    }
}

/// 运行安全境界（铁闸一）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityPosture {
    /// 公网零真值脱敏（默认）
    PublicAirlock,
    /// 可信政务内网直连
    TrustedIntranet,
    /// 纯离线红机熔断
    OfflineAirgap,
}

impl SecurityPosture {
    pub fn badge_label(&self) -> &'static str {
        match self {
            Self::PublicAirlock => "零真值脱敏",
            Self::TrustedIntranet => "内网直连",
            Self::OfflineAirgap => "离线熔断",
        }
    }
}

/// 视觉主题模式（极地钛白 vs 深空黑曜）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreference {
    /// 极地钛白（冷调精密浅色）
    PaperLight,
    /// 深空黑曜（精密仪器深色，默认）
    ObsidianDark,
}

/// 字号比例档位
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontScale {
    /// 标准精密档
    Standard,
    /// 舒展审阅档
    Relaxed,
}

/// 数据库表展示三态模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FolioViewMode {
    /// 单一表名：高密度多列矩阵名录
    CompactIndex,
    /// 表名 + 表头 + 3 行示例数据：横向样本透视切片
    SampleStrip,
    /// 升级版建筑感矩阵卡片（默认）
    #[default]
    MatrixCard,
}

/// 表引用坐标（精准绑定 Catalog + Schema + Name）
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TableRef {
    pub catalog: String,
    pub schema: String,
    pub name: String,
    pub is_view: bool,
    pub is_external: bool,
}

impl TableRef {
    pub fn qualified_sql(&self) -> String {
        fn q(ident: &str) -> String {
            format!("\"{}\"", ident.replace('"', "\"\""))
        }
        if self.is_external {
            format!("{}.{}.{}", q(&self.catalog), q(&self.schema), q(&self.name))
        } else if self.schema == "main" {
            q(&self.name)
        } else {
            format!("{}.{}", q(&self.schema), q(&self.name))
        }
    }
}

/// 全屏空间单张表的展示快照（同时支撑名录态、样本透视态、矩阵卡片态）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolioTableCard {
    pub table_ref: TableRef,
    pub row_count: u64,
    pub column_count: usize,
    pub numeric_col_count: usize,
    pub temporal_col_count: usize,
    pub text_col_count: usize,
    pub has_secret_columns: bool,
    /// 预览列头（最多前 6 列，供样本透视态完整呈现，卡片态取前 3 列）
    pub preview_headers: Vec<String>,
    /// 预览列短类型标签（如 `INT` / `DEC` / `DATE` / `TXT`）
    pub preview_types: Vec<String>,
    /// 预览列是否为数值右对齐
    pub preview_numeric: Vec<bool>,
    /// 预览列是否为涉密列
    pub preview_secret: Vec<bool>,
    /// 前 3 行真实样本数据（涉密值自动柔化）
    pub preview_rows: Vec<Vec<String>>,
    /// 数据来源标记
    pub provenance: Option<String>,
    /// 全量表列元数据（含精确数据类型与空气锁涉密分级，供展厅右侧结构检查舱 0 ms 瞬开及按列名反查表）
    #[serde(default)]
    pub columns: Vec<SheetColumn>,
    /// 是否为核心置顶表（置顶表优先浮现于展厅前排）
    #[serde(default)]
    pub is_pinned: bool,
    /// 用户自定义业务备注/口径说明（持久化于内务库，重命名与迁分区无损继承）
    #[serde(default)]
    pub user_note: Option<String>,
}

/// Schema 分区摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaSection {
    pub catalog: String,
    pub name: String,
    pub is_external: bool,
    pub table_count: usize,
}

impl SchemaSection {
    pub fn display_name(&self) -> String {
        if self.is_external {
            self.catalog.clone()
        } else if self.name == "main" {
            "默认分区".to_string()
        } else {
            self.name.clone()
        }
    }
}

/// 数据表列元数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetColumn {
    pub name: String,
    pub data_type: String,
    pub is_numeric: bool,
    pub sensitivity: SensitivityLevel,
}

impl SheetColumn {
    pub fn is_temporal(&self) -> bool {
        let u = self.data_type.to_ascii_uppercase();
        u.contains("DATE") || u.contains("TIME") || u.contains("INTERVAL")
    }

    pub fn short_type_badge(&self) -> &'static str {
        let u = self.data_type.to_ascii_uppercase();
        if u.contains("DECIMAL")
            || u.contains("NUMERIC")
            || u.contains("DOUBLE")
            || u.contains("FLOAT")
            || u.contains("REAL")
        {
            "小数"
        } else if u.contains("INT") {
            "整数"
        } else if u.contains("BOOL") {
            "布尔"
        } else if u.contains("DATE") || u.contains("TIME") {
            "日期"
        } else {
            "文本"
        }
    }
}

/// 当前列排序状态
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortState {
    pub column: String,
    pub descending: bool,
    pub pinyin_collation: bool,
}

/// 单列漏斗筛选条件快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveColumnFilter {
    pub column: String,
    pub raw_expr: String,
    pub display_chip: String,
}

/// 全屏数据表滑动窗口结果（支持百万行虚拟滚动按需拉取与 Shift 多重排序）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetPage {
    pub sql: String,
    pub summary_tag: Option<String>,
    pub columns: Vec<SheetColumn>,
    pub rows: Vec<Vec<Option<String>>>,
    pub total_rows: u64,
    pub offset: u64,
    pub elapsed_ms: u64,
    /// 按优先级排列的当前排序规则（单列排序为 1 项，Shift+点击可叠加多项）
    pub sort_states: Vec<SortState>,
    pub active_filters: Vec<ActiveColumnFilter>,
    /// 全局放大镜跨全表任意列筛选关键词（非空时表格原地仅展示命中行）
    #[serde(default)]
    pub global_search_query: Option<String>,
    /// 当为纯物理表直开（无筛选/无排序）时记录带引号表名，供千万行视口走 DuckDB `rowid` O(1) 极速分页
    #[serde(default)]
    pub direct_table_sql: Option<String>,
    /// 当为物理表经筛选/排序后的视图时，记录 `__aurry_scratch` 中的有序 `rowid` 轻量索引表名（免去滚屏反复重排 200 列！）
    #[serde(default)]
    pub view_rid_table: Option<String>,
    /// 当前 `total_rows` 是否为元数据秒级估算值（后台异步精确 COUNT 校准后置 false）
    #[serde(default)]
    pub row_count_estimated: bool,
}

/// 列画像与分布统计类别（双击表头右侧抽屉专用）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColumnProfileKind {
    Numeric,
    Temporal,
    Categorical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NumericProfileMetrics {
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub mean: f64,
    pub p75: f64,
    pub max: f64,
    pub std_dev: f64,
    pub sum: f64,
}

/// 日期/时间列分布统计的时间粒度（支持自动判别与手动按年/季/月/周/日/时切换）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TemporalGranularity {
    #[default]
    Auto,
    Year,
    Quarter,
    Month,
    Week,
    Day,
    Hour,
}

impl TemporalGranularity {
    pub const ALL_CHOICES: [Self; 7] = [
        Self::Auto,
        Self::Year,
        Self::Quarter,
        Self::Month,
        Self::Week,
        Self::Day,
        Self::Hour,
    ];

    pub fn short_label_cn(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Year => "年",
            Self::Quarter => "季",
            Self::Month => "月",
            Self::Week => "周",
            Self::Day => "日",
            Self::Hour => "时",
        }
    }

    pub fn unit_cn(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Year => "年",
            Self::Quarter => "季度",
            Self::Month => "个月",
            Self::Week => "周",
            Self::Day => "天",
            Self::Hour => "小时",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalProfileMetrics {
    pub min_val: String,
    pub max_val: String,
    pub requested_granularity: TemporalGranularity,
    pub active_granularity: TemporalGranularity,
    pub span_human: String,
    pub period_count: u64,
    pub peak_label: String,
    pub peak_count: u64,
    /// 周一(0) ~ 周日(6) 分布行数（周内节律）
    pub weekday_counts: [u64; 7],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextLengthMetrics {
    pub min_chars: usize,
    pub max_chars: usize,
    pub avg_chars: f64,
}

/// 直方图分桶或高频值条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistributionBucket {
    pub label: String,
    pub detail: String,
    pub count: u64,
    pub share: f64,
    /// 可选直筛表达式（点击该时段/高频条目即可一键筛选表格）
    #[serde(default)]
    pub filter_expr: Option<String>,
}

/// 双击表头生成的单列全景统计与分布画像
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnProfile {
    pub column_name: String,
    pub data_type: String,
    pub kind: ColumnProfileKind,
    pub sensitivity: SensitivityLevel,
    pub total_rows: u64,
    pub non_null_count: u64,
    pub null_count: u64,
    pub distinct_count: u64,
    pub numeric: Option<NumericProfileMetrics>,
    pub temporal: Option<TemporalProfileMetrics>,
    pub text_len: Option<TextLengthMetrics>,
    pub buckets: Vec<DistributionBucket>,
    pub elapsed_ms: u64,
}

/// 数据修改（UPDATE / DELETE）原地预演单格差异
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutationCellDiff {
    pub old_val: Option<String>,
    pub new_val: Option<String>,
    pub changed: bool,
}

/// 数据修改原地预演行差异
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutationDiffRow {
    pub ordinal: u64,
    pub is_deleted: bool,
    pub cells: Vec<MutationCellDiff>,
}

/// 数据修改类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutationKind {
    Update,
    Delete,
}

/// 数据修改（UPDATE / DELETE）事务级零副作用预演快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutationPreview {
    pub kind: MutationKind,
    pub sql: String,
    pub target_table: TableRef,
    pub affected_rows: u64,
    pub updated_rows: u64,
    pub deleted_rows: u64,
    pub columns: Vec<SheetColumn>,
    pub diff_rows: Vec<MutationDiffRow>,
    pub elapsed_ms: u64,
}

/// `@` 拼音首字母与 SQL 代码舱智能补全词条
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionKind {
    Table,
    Column,
    Schema,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaCompletionItem {
    pub kind: CompletionKind,
    pub display_name: String,
    pub insert_sql: String,
    pub context_hint: String,
    pub pinyin_initials: String,
    pub pinyin_full: String,
}

/// 最近使用过的用户库书签
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentUserDb {
    pub path: PathBuf,
    pub name: String,
    pub last_opened_ts: i64,
}

/// 已挂载的多数据库协同外部库信息（`.duckdb` / `.sqlite`，支持只读 / 读写切换与随工作区持久化）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedDatabaseInfo {
    pub alias: String,
    pub path: PathBuf,
    pub read_only: bool,
    pub table_count: usize,
}

/// 沉浸式 Agent 对话持久化记录（跨关闭/重启完整保留多轮业务对话、产物图表与 AI 上下文记忆）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedAgentSessionRecord {
    pub session_id: String,
    pub workspace_key: String,
    pub workspace_label: String,
    pub title: String,
    pub updated_ts: i64,
    pub updated_label: String,
    pub turn_count: usize,
    pub turns_json: String,
    pub brain_json: String,
}

/// 专供后续大模型 / Agent 感知上下文的底层结构化遥测日志分类（对人类 UI 不可见）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentTelemetryKind {
    WorkspaceLifecycle,
    TableFocus,
    SqlExecution,
    SqlError,
    FilterOrSort,
    MutationAirlock,
    SecurityPosture,
    AgentInteraction,
}

/// 底层 Agent 专属黑匣子日志条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTelemetryEntry {
    pub id: i64,
    pub ts: i64,
    pub kind: AgentTelemetryKind,
    pub actor: String,
    pub workspace_key: String,
    pub active_table: Option<String>,
    pub summary: String,
    pub sql_or_payload: Option<String>,
    pub error_detail: Option<String>,
    pub row_count: Option<u64>,
    pub elapsed_ms: Option<u64>,
}

fn default_ui_font_size() -> f32 {
    13.0
}

fn default_chat_font_size() -> f32 {
    14.5
}

fn default_editor_font_family() -> String {
    "Cascadia Mono".to_string()
}

fn default_editor_font_size() -> f32 {
    13.5
}

fn default_ambient_pond() -> bool {
    true
}

// ===== M4：AI 模型引擎、四道涉密铁闸、业务记忆与个人口令协议 =====

/// 内置主流模型供应商预设（覆盖国产旗舰、本机/政务内网私有部署与海外模型）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LlmProviderPreset {
    #[default]
    DeepSeek,
    Qwen,
    Zhipu,
    Kimi,
    Doubao,
    Ollama,
    IntranetVllm,
    Anthropic,
    Gemini,
    OpenAi,
    CustomOpenAi,
}

/// 底层线缆流式协议形态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LlmWireFormat {
    /// OpenAI Chat Completions 兼容协议（支持 DeepSeek-R1 `reasoning_content` 工具回放）
    #[default]
    OpenAiCompat,
    /// Anthropic Messages 原生流式协议
    Anthropic,
    /// Google Gemini GenerateContent 原生流式协议
    Gemini,
}

/// 用户自定义大模型接口配置（支持自定义显示名称、独立端点、模型、协议与专属钥匙串密钥，支持不限个数）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomLlmEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub wire_format: LlmWireFormat,
}

impl LlmProviderPreset {
    pub const ALL: [Self; 11] = [
        Self::DeepSeek,
        Self::Qwen,
        Self::Zhipu,
        Self::Kimi,
        Self::Doubao,
        Self::Ollama,
        Self::IntranetVllm,
        Self::Anthropic,
        Self::Gemini,
        Self::OpenAi,
        Self::CustomOpenAi,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek",
            Self::Qwen => "qwen",
            Self::Zhipu => "zhipu",
            Self::Kimi => "kimi",
            Self::Doubao => "doubao",
            Self::Ollama => "ollama",
            Self::IntranetVllm => "intranet_vllm",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::OpenAi => "openai",
            Self::CustomOpenAi => "custom",
        }
    }

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::DeepSeek => "DeepSeek",
            Self::Qwen => "通义千问",
            Self::Zhipu => "智谱 GLM",
            Self::Kimi => "Kimi",
            Self::Doubao => "豆包",
            Self::Ollama => "本地 Ollama",
            Self::IntranetVllm => "内网 vLLM",
            Self::Anthropic => "Claude",
            Self::Gemini => "Gemini",
            Self::OpenAi => "OpenAI",
            Self::CustomOpenAi => "自定义接口",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Qwen => "https://dashscope.aliyuncs.com/compatible-mode/v1",
            Self::Zhipu => "https://open.bigmodel.cn/api/paas/v4",
            Self::Kimi => "https://api.moonshot.cn/v1",
            Self::Doubao => "https://ark.cn-beijing.volces.com/api/v3",
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::IntranetVllm => "http://10.0.0.10:8000/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::CustomOpenAi => "http://127.0.0.1:8080/v1",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek-chat",
            Self::Qwen => "qwen-plus",
            Self::Zhipu => "glm-4-plus",
            Self::Kimi => "moonshot-v1-32k",
            Self::Doubao => "doubao-pro-32k",
            Self::Ollama => "qwen2.5:14b",
            Self::IntranetVllm => "deepseek-r1-32b",
            Self::Anthropic => "claude-sonnet-4-20250514",
            Self::Gemini => "gemini-2.5-flash",
            Self::OpenAi => "gpt-4.1-mini",
            Self::CustomOpenAi => "default",
        }
    }

    pub fn wire_format(self) -> LlmWireFormat {
        match self {
            Self::Anthropic => LlmWireFormat::Anthropic,
            Self::Gemini => LlmWireFormat::Gemini,
            _ => LlmWireFormat::OpenAiCompat,
        }
    }

    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama | Self::IntranetVllm | Self::CustomOpenAi)
    }

    pub fn is_local_or_intranet(self) -> bool {
        matches!(self, Self::Ollama | Self::IntranetVllm)
    }
}

fn default_llm_temperature() -> f32 {
    0.15
}

fn default_llm_max_steps() -> usize {
    0
}

fn default_llm_max_output_tokens() -> u32 {
    // 0 = 不限（不人为截断模型单次输出，由大模型原生最大输出能力决定）
    0
}

fn default_context_table_limit() -> usize {
    16
}

fn default_auto_ai_suggestions() -> bool {
    true
}

fn default_intranet_cidrs() -> Vec<String> {
    vec![
        "127.0.0.0/8".to_string(),
        "10.0.0.0/8".to_string(),
        "172.16.0.0/12".to_string(),
        "192.168.0.0/16".to_string(),
    ]
}

/// 大模型深度思考强度（自动映射至 OpenAI reasoning_effort / Claude thinking / Gemini thinkingConfig / DeepSeek-R1）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReasoningEffort {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl ReasoningEffort {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Low => "轻量",
            Self::Medium => "均衡",
            Self::High => "深度",
        }
    }

    pub fn cycle_next(self) -> Self {
        match self {
            Self::Off => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Off,
        }
    }

    pub fn openai_str(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }

    pub fn anthropic_budget_tokens(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Low => Some(2048),
            Self::Medium => Some(6144),
            Self::High => Some(12288),
        }
    }

    pub fn gemini_budget_tokens(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Low => 2048,
            Self::Medium => 6144,
            Self::High => 12288,
        }
    }
}

/// 智能助手工具执行审批策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ToolApprovalMode {
    /// 标准护栏：L0 只读与 L1 衍生建表自动执行，L2 修改原表强制预演审批
    #[default]
    Standard,
    /// 严格审阅：仅 L0 只读自动执行，L1 建表与 L2 变更均需审阅
    Strict,
    /// 只读探索：仅允许只读分析工具，禁止一切写表操作
    ReadOnly,
}

impl ToolApprovalMode {
    pub const ALL: [Self; 3] = [Self::Standard, Self::Strict, Self::ReadOnly];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Standard => "标准护栏",
            Self::Strict => "严格审阅",
            Self::ReadOnly => "纯只读",
        }
    }

    pub fn desc_cn(self) -> &'static str {
        match self {
            Self::Standard => "L0 只读与 L1 衍生表自动放行，L2 原表修改强制差异审批",
            Self::Strict => "仅 L0 只读自动放行，所有建表、清洗落库与改表均需确认",
            Self::ReadOnly => "彻底锁定只读查询与分布透视，禁止任何写操作",
        }
    }
}

/// 智能助手分析表达风格
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AssistantStyle {
    /// 严谨数据分析师与审计搭档
    #[default]
    Analyst,
    /// 极致精炼的高管结论简报
    Executive,
    /// 注重步骤拆解与 SQL 讲解的专家导师
    Mentor,
}

impl AssistantStyle {
    pub const ALL: [Self; 3] = [Self::Analyst, Self::Executive, Self::Mentor];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Analyst => "严谨审计",
            Self::Executive => "高管简报",
            Self::Mentor => "专家拆解",
        }
    }

    pub fn prompt_directive(self) -> &'static str {
        match self {
            Self::Analyst => "表达风格：严谨审计分析。优先给出核心量化发现，再用清晰 Markdown 表格列出关键维度与异常核查点，最后给可执行核查建议。",
            Self::Executive => "表达风格：极简高管简报。先用 1~2 句加粗给出一针见血的结论，再用不超过 5 行的要点和精简表格支撑，杜绝冗余铺垫。",
            Self::Mentor => "表达风格：专家拆解教学。清晰阐明口径假设、分析路径与 SQL 核心逻辑，帮助用户透彻理解每一步计算依据。",
        }
    }
}

/// 探测或内置档案识别出的单个模型能力画像
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedModelInfo {
    pub id: String,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub supports_reasoning: bool,
    pub supports_tools: bool,
    /// 数据来源标记（如 `API 实测` / `Ollama 元数据` / `内置档案`）
    pub source: String,
}

/// 大模型接口「一键探测」结果报告（真实拉取模型列表 + 窗口元数据 + 连通延迟）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProbeReport {
    pub latency_ms: u64,
    pub summary: String,
    pub active_model: ProbedModelInfo,
    pub available_models: Vec<ProbedModelInfo>,
}

/// 将 Token 数量格式化为紧凑可读标签（如 `32K` / `128K` / `1M`）
pub fn format_token_count_short(tokens: usize) -> String {
    if tokens >= 1_000_000 {
        let m = (tokens as f64) / 1_000_000.0;
        if (m - m.round()).abs() < 0.05 {
            format!("{:.0}M", m)
        } else {
            format!("{:.1}M", m)
        }
    } else if tokens >= 1_000 {
        let k = (tokens as f64) / 1_000.0;
        if (k - k.round()).abs() < 0.05 || k >= 100.0 {
            format!("{:.0}K", k)
        } else {
            format!("{:.1}K", k)
        }
    } else {
        tokens.to_string()
    }
}

/// 内置主流模型能力档案（当接口 `/models` 不返回窗口字段时自动精准补全，绝不拍脑袋硬限 22K）
pub fn infer_model_capabilities(model_id: &str, provider: LlmProviderPreset) -> ProbedModelInfo {
    let m = model_id.trim().to_ascii_lowercase();
    let (ctx, out, reasoning, tools) = if m.contains("gemini-2.5")
        || m.contains("gemini-2.0")
        || m.contains("gemini-3")
        || m.contains("gemini-1.5")
    {
        (1_048_576, 65_536, m.contains("2.5") || m.contains("3") || m.contains("thinking"), true)
    } else if m.contains("claude-sonnet-4")
        || m.contains("claude-opus-4")
        || m.contains("claude-4")
        || m.contains("claude-3-7")
        || m.contains("claude-3.7")
    {
        (200_000, 32_768, true, true)
    } else if m.contains("claude-3-5") || m.contains("claude-3.5") {
        (200_000, 8_192, false, true)
    } else if m.contains("claude-3") {
        (200_000, 4_096, false, true)
    } else if m.contains("gpt-5") {
        (400_000, 32_768, true, true)
    } else if m.contains("gpt-4.1") {
        (1_048_576, 32_768, false, true)
    } else if m.starts_with("o3") || m.starts_with("o4") || m.starts_with("o1") || m.contains("/o3") || m.contains("/o4") {
        (200_000, 32_768, true, true)
    } else if m.contains("gpt-4o") || m.contains("gpt-4-turbo") {
        (128_000, 16_384, false, true)
    } else if m.contains("deepseek-reasoner") || m.contains("deepseek-r1") {
        (128_000, 65_536, true, true)
    } else if m.contains("deepseek") {
        (128_000, 8_192, m.contains("v3.2") || m.contains("thinking"), true)
    } else if m.contains("qwq") || m.contains("qwen3") || m.contains("qwen-3") {
        (128_000, 16_384, true, true)
    } else if m.contains("qwen") {
        (128_000, 8_192, m.contains("thinking"), true)
    } else if m.contains("kimi-k2") || m.contains("moonshot-v1-128k") || m.contains("kimi") {
        (256_000, 16_384, m.contains("thinking") || m.contains("k2"), true)
    } else if m.contains("glm-4") || m.contains("glm-z1") || m.contains("doubao") || m.contains("minimax") || m.contains("hunyuan") {
        (128_000, 8_192, m.contains("z1") || m.contains("thinking") || m.contains("r1"), true)
    } else if provider == LlmProviderPreset::Ollama || provider == LlmProviderPreset::IntranetVllm {
        (32_768, 8_192, m.contains("r1") || m.contains("qwq") || m.contains("qwen3"), true)
    } else {
        (128_000, 8_192, m.contains("reasoner") || m.contains("thinking"), true)
    };

    ProbedModelInfo {
        id: model_id.trim().to_string(),
        context_window: Some(ctx),
        max_output_tokens: Some(out),
        supports_reasoning: reasoning,
        supports_tools: tools,
        source: "内置档案".to_string(),
    }
}

/// 每个模型供应商独立记忆的端点与模型名（切换供应商或重开设置时永不重置用户自定义模型）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProviderSavedProfile {
    pub base_url: String,
    pub model: String,
}

/// 大模型连接配置（真实 API Key 隔离存储于系统原生钥匙串/凭据管理器，永不落盘明文设置 JSON）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    #[serde(default)]
    pub provider: LlmProviderPreset,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    /// 各供应商已保存/已输入的端点与模型名记忆表（key 为 `LlmProviderPreset::key()`）
    #[serde(default)]
    pub provider_profiles: std::collections::BTreeMap<String, LlmProviderSavedProfile>,
    /// 用户创建的自定义名称大模型接口列表（不限个数，每个接口独立保管 API 密钥与协议）
    #[serde(default)]
    pub custom_endpoints: Vec<CustomLlmEndpoint>,
    /// 当前激活的自定义接口 ID（`Some(id)` 时优先覆盖内置预设，`None` 时使用 `provider` 预设）
    #[serde(default)]
    pub active_custom_endpoint_id: Option<String>,
    #[serde(default = "default_llm_temperature")]
    pub temperature: f32,
    #[serde(default = "default_llm_max_steps")]
    pub max_steps: usize,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
    #[serde(default = "default_llm_max_output_tokens")]
    pub max_output_tokens: u32,
    /// 模型上下文窗口上限（0 = 自动按探测结果/内置档案自适应，>0 = 实测或用户手动指定）
    #[serde(default)]
    pub context_window_tokens: u32,
    #[serde(default = "default_context_table_limit")]
    pub context_table_limit: usize,
    #[serde(default)]
    pub tool_approval_mode: ToolApprovalMode,
    #[serde(default)]
    pub assistant_style: AssistantStyle,
    #[serde(default)]
    pub custom_system_prompt: String,
    #[serde(default = "default_auto_ai_suggestions")]
    pub auto_ai_suggestions: bool,
    /// 允许智能助手将 `execute_sql` 查询结果自动覆盖展示到主表格浏览页（默认关闭，不打断用户当前看表）
    #[serde(default)]
    pub auto_show_sql_in_sheet: bool,
    #[serde(default = "default_intranet_cidrs")]
    pub intranet_cidr_whitelist: Vec<String>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        let p = LlmProviderPreset::DeepSeek;
        Self {
            provider: p,
            base_url: p.default_base_url().to_string(),
            model: p.default_model().to_string(),
            provider_profiles: std::collections::BTreeMap::new(),
            custom_endpoints: Vec::new(),
            active_custom_endpoint_id: None,
            temperature: default_llm_temperature(),
            max_steps: default_llm_max_steps(),
            reasoning_effort: ReasoningEffort::Medium,
            max_output_tokens: default_llm_max_output_tokens(),
            context_window_tokens: 0,
            context_table_limit: default_context_table_limit(),
            tool_approval_mode: ToolApprovalMode::Standard,
            assistant_style: AssistantStyle::Analyst,
            custom_system_prompt: String::new(),
            auto_ai_suggestions: default_auto_ai_suggestions(),
            auto_show_sql_in_sheet: false,
            intranet_cidr_whitelist: default_intranet_cidrs(),
        }
    }
}

impl LlmConfig {
    /// 获取当前选中的自定义接口（若当前处于自定义接口模式）
    pub fn active_custom_endpoint(&self) -> Option<&CustomLlmEndpoint> {
        let id = self.active_custom_endpoint_id.as_deref()?;
        self.custom_endpoints.iter().find(|ep| ep.id == id)
    }

    /// 当前活跃引擎在系统钥匙串 / 隔离密钥库中的存储键（自定义接口拥有各自独立密钥槽）
    pub fn active_keychain_key(&self) -> String {
        if let Some(ep) = self.active_custom_endpoint() {
            format!("custom:{}", ep.id)
        } else {
            self.provider.key().to_string()
        }
    }

    /// 当前活跃引擎的中文展示名称（自定义接口显示用户自定义名称）
    pub fn active_display_name(&self) -> String {
        if let Some(ep) = self.active_custom_endpoint() {
            let trimmed = ep.name.trim();
            if trimmed.is_empty() {
                "自定义接口".to_string()
            } else {
                trimmed.to_string()
            }
        } else {
            self.provider.label_cn().to_string()
        }
    }

    /// 当前活跃引擎的有效流式线缆协议
    pub fn effective_wire_format(&self) -> LlmWireFormat {
        if let Some(ep) = self.active_custom_endpoint() {
            ep.wire_format
        } else {
            self.provider.wire_format()
        }
    }

    /// 当前活跃引擎是否为本机/内网直连地址（自定义接口自动识别 localhost / 127.0.0.1 / 私有网段）
    pub fn is_active_local_or_intranet(&self) -> bool {
        if let Some(ep) = self.active_custom_endpoint() {
            let url = if ep.base_url.trim().is_empty() {
                self.base_url.as_str()
            } else {
                ep.base_url.as_str()
            };
            let lower = url.to_ascii_lowercase();
            lower.contains("127.0.0.1")
                || lower.contains("localhost")
                || lower.contains("::1")
                || lower.contains("://10.")
                || lower.contains("://192.168.")
                || lower.contains("://172.16.")
        } else {
            self.provider.is_local_or_intranet()
        }
    }

    /// 当前活跃引擎是否默认需要 API Key
    pub fn active_requires_api_key(&self) -> bool {
        !self.is_active_local_or_intranet()
    }

    /// 当前模型有效上下文窗口（优先采用实测/手动指定值，否则按模型名智能识别，告别硬编码 22K/32K）
    pub fn effective_context_window(&self) -> usize {
        if self.context_window_tokens > 0 {
            return (self.context_window_tokens as usize).clamp(4_096, 2_000_000);
        }
        infer_model_capabilities(&self.model, self.provider)
            .context_window
            .unwrap_or(64_000) as usize
    }

    /// 当前会话历史自动压缩阈值（按有效上下文窗口的 70% 动态分配并预留输出空间，安全且不浪费长窗口）
    pub fn effective_history_token_budget(&self) -> usize {
        let win = self.effective_context_window();
        let reserved_out = (self.effective_max_output_tokens() as usize).min(win / 4);
        let usable = win.saturating_sub(reserved_out);
        ((usable * 7) / 10).clamp(6_000, 650_000)
    }

    /// 实际下发给接口的单次输出上限。
    ///
    /// `max_output_tokens == 0`（不限）时显式取该模型的原生最大输出，而不是省略字段：
    /// 部分 OpenAI 兼容网关在缺省时会套用较低的默认值，省略反而会截短回答。
    pub fn effective_max_output_tokens(&self) -> u32 {
        if self.max_output_tokens > 0 {
            self.max_output_tokens
        } else {
            infer_model_capabilities(&self.model, self.provider)
                .max_output_tokens
                .unwrap_or(8_192)
        }
    }
}

/// 搭档业务记忆条（支持全局与单库级业务口径沉淀，在偏好页完全透明可删）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceMemoryItem {
    pub id: i64,
    pub scope: String,
    pub title: String,
    pub content: String,
    pub created_ts: i64,
}

/// 个人口令执行形态：AI 提示词模板 vs 零 Token 本地确定性 Python 配方
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SkillKind {
    #[default]
    Prompt,
    PythonRecipe,
}

impl SkillKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::PythonRecipe => "python_recipe",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("python_recipe") {
            Self::PythonRecipe
        } else {
            Self::Prompt
        }
    }
}

/// 个人口令结晶（`/洗月报` 等参数化 AI 模板或零 Token 本地 Python 配方）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProceduralSkill {
    pub id: i64,
    pub trigger: String,
    pub description: String,
    pub prompt_template: String,
    #[serde(default)]
    pub kind: SkillKind,
    pub created_ts: i64,
}

/// SQL / Python 双引擎代码舱持久化执行历史条目（支持一键载入、立即复跑与星标收藏）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodeRunHistoryItem {
    pub id: i64,
    /// `"sql"` 或 `"python"`
    pub mode: String,
    pub code: String,
    pub summary: String,
    pub elapsed_ms: u64,
    pub ok: bool,
    pub pinned: bool,
    pub created_ts: i64,
}

/// 双表极速对账 · 单行差异状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableDiffStatus {
    Added,
    Removed,
    Modified,
}

/// 双表极速对账 · 单个对比列单元格新旧对照
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TableDiffCell {
    pub old_val: Option<String>,
    pub new_val: Option<String>,
    pub changed: bool,
}

/// 双表极速对账 · 单条差异行样本
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TableDiffRow {
    pub status: TableDiffStatus,
    pub key_values: Vec<Option<String>>,
    pub cells: Vec<TableDiffCell>,
}

/// 双表极速对账 · 完整对账汇总与样本报告（基于 DuckDB 单遍 FULL OUTER JOIN，无笛卡尔爆炸）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDiffReport {
    pub left_table: TableRef,
    pub right_table: TableRef,
    pub key_columns: Vec<String>,
    pub compare_columns: Vec<String>,
    pub left_total_rows: u64,
    pub right_total_rows: u64,
    pub added_count: u64,
    pub removed_count: u64,
    pub modified_count: u64,
    pub unchanged_count: u64,
    pub sample_rows: Vec<TableDiffRow>,
    pub sample_limit: usize,
    pub materialize_sql: String,
    pub elapsed_ms: u64,
}

/// 第四道铁闸：出境报文实时透视与 SHA-256 防篡改链记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AirlockAuditRecord {
    pub id: i64,
    pub ts: i64,
    pub provider: String,
    pub model: String,
    pub posture: SecurityPosture,
    pub endpoint: String,
    pub blocked: bool,
    pub block_reason: Option<String>,
    pub fpe_count: usize,
    pub entity_count: usize,
    pub masked_payload_preview: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

/// 实时界面焦点态势快照（支撑隐式视线指代与 AI 视野精准控场）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FocusContext {
    pub db_title: String,
    pub is_in_memory: bool,
    pub stage_label: String,
    pub active_table: Option<TableRef>,
    pub focused_column: Option<String>,
    pub selected_row_range: Option<(usize, usize)>,
    pub selected_columns: Vec<String>,
    pub active_filters: Vec<String>,
    pub active_sorts: Vec<String>,
    /// 用户在右侧「AI 视界」中主动屏蔽的库表（`schema.table`），不会注入提示词
    #[serde(default)]
    pub excluded_tables: Vec<String>,
}

/// 单条双向涉密代号映射（仅存活于本机内存会话，供并排 Diff 与沙盘对照）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirlockTokenMapping {
    pub category: String,
    pub original: String,
    pub masked: String,
    pub method: String,
}

/// 单段对齐的脱敏前后对比片段（高亮字节区间在构造报告时一次性预计算，UI 渲染 0ms 零 diff 抖动）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirlockDiffSegment {
    pub source_tag: String,
    pub before_text: String,
    pub after_text: String,
    /// `before_text` 中的 UTF-8 字节高亮区间 `(start, end)`
    #[serde(default)]
    pub before_spans: Vec<(usize, usize)>,
    /// `after_text` 中的 UTF-8 字节高亮区间 `(start, end)`
    #[serde(default)]
    pub after_spans: Vec<(usize, usize)>,
    #[serde(default)]
    pub hit_count: usize,
}

/// 单次出境前后可视差异报告（驱动沉浸页「脱敏对照」与治理中心「出境审计 Diff」）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AirlockDiffReport {
    pub before_preview: String,
    pub after_preview: String,
    pub fpe_count: usize,
    pub entity_count: usize,
    pub mappings: Vec<AirlockTokenMapping>,
    pub posture: SecurityPosture,
    /// 按消息/工具片段对齐的高亮对照卡（预计算区间，前端直接渲染）
    #[serde(default)]
    pub segments: Vec<AirlockDiffSegment>,
}

/// 实时「AI 视界」快照（透明展示智能助手此轮究竟看到了哪些表、列、记忆与 Token 预算）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentContextLensSnapshot {
    /// `(schema.table, row_count, col_count, has_secret)`
    pub visible_tables: Vec<(String, u64, usize, bool)>,
    pub excluded_count: usize,
    pub focused_table: Option<String>,
    pub focused_column: Option<String>,
    pub injected_memories: Vec<(String, String)>,
    pub armed_secret_terms: usize,
    pub armed_secret_columns: usize,
    pub estimated_prompt_tokens: usize,
    pub token_budget: usize,
}

/// 涉密治理中心「全库密级雷达」单列资产条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetClassificationItem {
    pub table_ref: TableRef,
    pub column_name: String,
    pub data_type: String,
    pub sensitivity: SensitivityLevel,
    pub reason_cn: String,
    pub is_user_override: bool,
    pub sample_preview: String,
}

/// 自动从查询结果推断出的原生 GPU 图表数据点
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartDataPoint {
    pub label: String,
    pub value: f64,
}

/// 原生交互图表形态（供大模型声明式指定或用户手动切换）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AgentChartKind {
    #[default]
    Bar,
    Line,
}

/// 原生交互图表规格（供沉浸页右侧「产物与图表」直接渲染 BarChart / LineChart）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentChartSpec {
    pub title: String,
    pub x_label: String,
    pub y_label: String,
    #[serde(default)]
    pub kind: AgentChartKind,
    #[serde(default)]
    pub subtitle: Option<String>,
    pub points: Vec<ChartDataPoint>,
}

/// 工具权限风险等级（L0 静默只读 / L1 可逆建表导出 / L2 原地变更审批）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolRiskLevel {
    L0ReadOnly,
    L1Reversible,
    L2Destructive,
}

impl ToolRiskLevel {
    pub fn tag_cn(self) -> &'static str {
        match self {
            Self::L0ReadOnly => "L0 只读",
            Self::L1Reversible => "L1 可逆",
            Self::L2Destructive => "L2 审阅",
        }
    }
}

/// 回复内活体可调参数（点击即可原位反跑局部参数，无需重打整句）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineTweakSpan {
    pub label: String,
    pub current_value: String,
    pub next_label: String,
    pub rerun_prompt: String,
}

/// 悬浮指令舱上方的动态情境灵光胶囊
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextualChip {
    pub label: String,
    pub prompt: String,
    pub local_fast_path: bool,
}

/// 界面信息密度偏好（紧凑模式适合审计/财务大表高频浏览，舒适模式留白更从容）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiDensity {
    Compact,
    #[default]
    Comfortable,
}

impl UiDensity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Comfortable => "舒适",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Compact => "压缩表行高约 22%，同屏展示更多记录",
            Self::Comfortable => "标准呼吸行高与留白，适合长时间阅览",
        }
    }
}

/// 空气锁出境合规审计报告导出格式（离线导出至桌面，含实时 SHA-256 哈希链校验结论）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditReportFormat {
    Markdown,
    Json,
}

impl AuditReportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Json => "json",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown 合规报告",
            Self::Json => "JSON 结构化凭证",
        }
    }
}

/// 空气锁合规审计报告导出回执
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReportReceipt {
    pub path: PathBuf,
    pub format: AuditReportFormat,
    pub record_count: usize,
    pub chain_intact: bool,
    pub total_fpe: usize,
    pub total_entity: usize,
}

/// 企业级「零真值、全形态」涉密双域合规档位（Airlock v3）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AirlockComplianceTier {
    /// 档位 1（均衡）：单元格强置换 + 结构基因 + 基础盲注拦截
    Standard,
    /// 档位 2（金融审计严控 · 默认）：SQL AST 盲注阻断 + k-匿名分组地板 + Python 物理盲算（绝不接触明文）
    #[default]
    StrictAudit,
    /// 档位 3（绝密零知识）：大模型仅见结构基因与 200 行合成影子表，代码验证后一键本机真表运行
    ZeroKnowledgeShadow,
}

impl AirlockComplianceTier {
    pub const ALL: [Self; 3] = [Self::Standard, Self::StrictAudit, Self::ZeroKnowledgeShadow];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Standard => "标准均衡",
            Self::StrictAudit => "金融审计严控",
            Self::ZeroKnowledgeShadow => "绝密零知识影子表",
        }
    }

    pub fn desc_cn(self) -> &'static str {
        match self {
            Self::Standard => "单元格级可逆置换 + 结构基因；允许全局汇总，拦截明文回显",
            Self::StrictAudit => "推荐政企：SQL 禁盲注 + k-匿名聚合地板 + Python 沙箱物理盲算，杜绝拆字侧信道",
            Self::ZeroKnowledgeShadow => "最高机密：大模型仅在 200 行合成假表上写代码调试，云端 0 真值且 0 真实统计数值",
        }
    }
}

fn default_airlock_k_floor() -> u32 {
    5
}

/// 应用偏好设置快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemePreference,
    pub font_scale: FontScale,
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    #[serde(default = "default_editor_font_family")]
    pub editor_font_family: String,
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: f32,
    #[serde(default = "default_chat_font_size")]
    pub chat_font_size: f32,
    #[serde(default = "default_ambient_pond")]
    pub ambient_pond_enabled: bool,
    /// 减弱动态效果（关闭背景池塘帧循环与浮层/首行弹性过渡，适合长时间分析或远程桌面）
    #[serde(default)]
    pub reduced_motion: bool,
    /// 界面信息密度（紧凑 / 舒适）
    #[serde(default)]
    pub ui_density: UiDensity,
    #[serde(default)]
    pub folio_view_mode: FolioViewMode,
    pub security_posture: SecurityPosture,
    /// Airlock v3 双域涉密合规档位（默认金融审计严控）
    #[serde(default)]
    pub airlock_tier: AirlockComplianceTier,
    /// Airlock v3 k-匿名聚合最小分组样本数地板（默认 5，范围 3..=50）
    #[serde(default = "default_airlock_k_floor")]
    pub airlock_k_floor: u32,
    pub last_user_db: Option<PathBuf>,
    pub last_focused_table: Option<TableRef>,
    #[serde(default)]
    pub custom_secret_terms: Vec<String>,
    #[serde(default)]
    pub llm_config: LlmConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::ObsidianDark,
            font_scale: FontScale::Standard,
            ui_font_size: default_ui_font_size(),
            editor_font_family: default_editor_font_family(),
            editor_font_size: default_editor_font_size(),
            chat_font_size: default_chat_font_size(),
            ambient_pond_enabled: default_ambient_pond(),
            reduced_motion: false,
            ui_density: UiDensity::Comfortable,
            folio_view_mode: FolioViewMode::MatrixCard,
            security_posture: SecurityPosture::PublicAirlock,
            airlock_tier: AirlockComplianceTier::StrictAudit,
            airlock_k_floor: default_airlock_k_floor(),
            last_user_db: None,
            last_focused_table: None,
            custom_secret_terms: Vec::new(),
            llm_config: LlmConfig::default(),
        }
    }
}

/// 导出格式枚举（全纯 Rust 离线防损输出）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    Xlsx,
    Csv,
    Parquet,
    Json,
}

impl ExportFormat {
    pub const ALL: [Self; 4] = [Self::Xlsx, Self::Csv, Self::Parquet, Self::Json];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Csv => "csv",
            Self::Parquet => "parquet",
            Self::Json => "json",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Xlsx => "Excel",
            Self::Csv => "CSV",
            Self::Parquet => "Parquet",
            Self::Json => "JSON",
        }
    }

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Xlsx => "Excel 工作簿 (.xlsx)",
            Self::Csv => "CSV 表格 (.csv)",
            Self::Parquet => "Parquet 列式 (.parquet)",
            Self::Json => "JSON 数据 (.json)",
        }
    }

    pub fn desc_cn(self) -> &'static str {
        match self {
            Self::Xlsx => "长数字防科学计数法 · 中文列宽自适应 · 首行冻结",
            Self::Csv => "纯净 UTF-8 带 BOM · Excel 双击打开中文不乱码",
            Self::Parquet => "高压缩列式归档 · 百万行极速互通",
            Self::Json => "标准 UTF-8 结构化数组 · 便于程序消费",
        }
    }

    pub fn from_path(path: &std::path::Path) -> Self {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("xlsx")
            .to_ascii_lowercase()
            .as_str()
        {
            "xlsx" => Self::Xlsx,
            "parquet" => Self::Parquet,
            "json" | "jsonl" | "ndjson" => Self::Json,
            _ => Self::Csv,
        }
    }
}

/// CSV 导出字符编码（全面兼容现代 Excel、Linux 工具与传统政企/财务系统）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportCsvEncoding {
    /// UTF-8 带 BOM（macOS / Windows Excel 双击直开中文零乱码，默认）
    #[default]
    Utf8Bom,
    /// 纯净 UTF-8 无 BOM（适合 Python / 工程脚本 / Linux 管道）
    Utf8,
    /// GB18030 国标编码（兼容老版财务软件、银行网银与政务上传门户）
    Gb18030,
}

impl ExportCsvEncoding {
    pub const ALL: [Self; 3] = [Self::Utf8Bom, Self::Utf8, Self::Gb18030];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf8 => "UTF-8",
            Self::Gb18030 => "GB18030",
        }
    }
}

/// CSV 导出列分隔符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportCsvDelimiter {
    #[default]
    Comma,
    Tab,
    Semicolon,
}

impl ExportCsvDelimiter {
    pub const ALL: [Self; 3] = [Self::Comma, Self::Tab, Self::Semicolon];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Comma => "逗号 (,)",
            Self::Tab => "制表符 (Tab)",
            Self::Semicolon => "分号 (;)",
        }
    }

    pub fn duckdb_delim(self) -> &'static str {
        match self {
            Self::Comma => ",",
            Self::Tab => "\t",
            Self::Semicolon => ";",
        }
    }
}

/// Parquet 导出压缩编解码器
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportParquetCompression {
    #[default]
    Zstd,
    Snappy,
    Uncompressed,
}

impl ExportParquetCompression {
    pub const ALL: [Self; 3] = [Self::Zstd, Self::Snappy, Self::Uncompressed];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Zstd => "ZSTD 高压",
            Self::Snappy => "Snappy 极速",
            Self::Uncompressed => "无压缩",
        }
    }

    pub fn duckdb_token(self) -> &'static str {
        match self {
            Self::Zstd => "ZSTD",
            Self::Snappy => "SNAPPY",
            Self::Uncompressed => "UNCOMPRESSED",
        }
    }
}

/// JSON 导出组织形态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportJsonStyle {
    /// 标准 JSON 对象数组 `[{...}, {...}]`
    #[default]
    Array,
    /// NDJSON / JSON Lines（每行一条独立 JSON，适合大数据与流式消费）
    JsonLines,
}

impl ExportJsonStyle {
    pub const ALL: [Self; 2] = [Self::Array, Self::JsonLines];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Array => "JSON 数组",
            Self::JsonLines => "JSONL 逐行",
        }
    }
}

/// 单列导出脱敏覆盖模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportColumnMaskMode {
    /// 跟随全局涉密脱敏开关
    #[default]
    InheritGlobal,
    /// 强制柔化脱敏（如 `张··` / `1101··`）
    SoftMask,
    /// 强制原样明文写出
    Plaintext,
    /// 强制清空置空（保留列结构但抹除全部值）
    BlankOut,
}

impl ExportColumnMaskMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            Self::InheritGlobal => "跟随全局",
            Self::SoftMask => "柔化脱敏",
            Self::Plaintext => "原样明文",
            Self::BlankOut => "整列置空",
        }
    }

    pub fn cycle_next(self) -> Self {
        match self {
            Self::InheritGlobal => Self::SoftMask,
            Self::SoftMask => Self::BlankOut,
            Self::BlankOut => Self::Plaintext,
            Self::Plaintext => Self::InheritGlobal,
        }
    }
}

/// 单列导出映射配置（勾选裁剪 + 别名重命名 + 逐列脱敏策略）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportColumnPlan {
    pub source_name: String,
    pub alias: String,
    pub include: bool,
    #[serde(default)]
    pub mask_mode: ExportColumnMaskMode,
}

/// 导出参数配置（涵盖格式、编码、压缩、列裁剪、脱敏与行数范围）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// CSV 是否写入 UTF-8 BOM（兼容旧字段；优先以 `csv_encoding` 为准）
    pub csv_utf8_bom: bool,
    /// 导出时自动对涉密列做柔化脱敏（防泄密外发）
    pub mask_secret_columns: bool,
    /// Excel 单表工作表名称
    pub sheet_name: Option<String>,
    #[serde(default)]
    pub csv_encoding: ExportCsvEncoding,
    #[serde(default)]
    pub csv_delimiter: ExportCsvDelimiter,
    #[serde(default)]
    pub parquet_compression: ExportParquetCompression,
    #[serde(default)]
    pub json_style: ExportJsonStyle,
    /// 一键物理排除全部涉密列（从导出表头与数据中彻底剔除）
    #[serde(default)]
    pub drop_secret_columns: bool,
    /// 可选导出行数上限（`None` = 全量无损导出）
    #[serde(default)]
    pub row_limit: Option<u64>,
    /// 单表列级裁剪/重命名/逐列脱敏计划（空表示导出全部列）
    #[serde(default)]
    pub column_plans: Vec<ExportColumnPlan>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Xlsx,
            csv_utf8_bom: true,
            mask_secret_columns: false,
            sheet_name: None,
            csv_encoding: ExportCsvEncoding::Utf8Bom,
            csv_delimiter: ExportCsvDelimiter::Comma,
            parquet_compression: ExportParquetCompression::Zstd,
            json_style: ExportJsonStyle::Array,
            drop_secret_columns: false,
            row_limit: None,
            column_plans: Vec::new(),
        }
    }
}

/// 按维度列自动拆分导出模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SplitExportMode {
    /// 拆分为同一份多 Sheet Excel 工作簿（每个分组值一个独立工作表）
    #[default]
    MultiSheetWorkbook,
    /// 拆分为目标文件夹下的每组独立文件（支持 XLSX / CSV / Parquet / JSON）
    PerGroupFiles,
}

impl SplitExportMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            Self::MultiSheetWorkbook => "多 Sheet 工作簿",
            Self::PerGroupFiles => "每组独立文件",
        }
    }
}

/// 导出完成回执
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportReceipt {
    pub path: PathBuf,
    pub format: ExportFormat,
    pub row_count: u64,
    pub col_count: usize,
    pub elapsed_ms: u64,
}

/// 导入同名冲突处理策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImportConflictPolicy {
    /// 自动追加数字后缀（零误覆盖，默认）
    #[default]
    AutoRename,
    /// 覆盖同名旧表
    Replace,
    /// 按列追加写入已有同名表
    Append,
}

impl ImportConflictPolicy {
    pub fn label_cn(self) -> &'static str {
        match self {
            Self::AutoRename => "自动重命名",
            Self::Replace => "覆盖原表",
            Self::Append => "追加写入",
        }
    }

    pub fn cycle_next(self) -> Self {
        match self {
            Self::AutoRename => Self::Replace,
            Self::Replace => Self::Append,
            Self::Append => Self::AutoRename,
        }
    }
}

/// 导入落盘模式：实体入库（物理表）或零拷贝外链（DuckDB VIEW 直读外部 Parquet/CSV/JSON）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImportStorageMode {
    /// 实体复制到主 `.duckdb` 物理表（独立便携、支持原地修改与删改）
    #[default]
    PhysicalTable,
    /// 零拷贝外链视图（0 字节库文件膨胀、秒级挂接数 GB 外部 Parquet / CSV / JSON）
    ZeroCopyExternalView,
}

impl ImportStorageMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            Self::PhysicalTable => "实体入库",
            Self::ZeroCopyExternalView => "零拷贝外链",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::PhysicalTable => Self::ZeroCopyExternalView,
            Self::ZeroCopyExternalView => Self::PhysicalTable,
        }
    }
}

/// 导入字段目标类型覆写（防止长编码误转数字、或将带货币/千分位文本转为数值/日期）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImportColumnTypeOverride {
    /// 沿用智能推断类型
    #[default]
    Auto,
    /// 强制文本（身份证/银行卡/邮编/前导零编号零失真）
    Varchar,
    /// 安全转换为整数（TRY_CAST BIGINT）
    BigInt,
    /// 安全转换为小数（自动剥离 ¥/$/逗号/元后 TRY_CAST DOUBLE）
    Double,
    /// 安全转换为日期（TRY_CAST DATE）
    Date,
}

impl ImportColumnTypeOverride {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Varchar,
        Self::BigInt,
        Self::Double,
        Self::Date,
    ];

    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Varchar => "文本",
            Self::BigInt => "整数",
            Self::Double => "小数",
            Self::Date => "日期",
        }
    }

    pub fn cycle_next(self) -> Self {
        match self {
            Self::Auto => Self::Varchar,
            Self::Varchar => Self::BigInt,
            Self::BigInt => Self::Double,
            Self::Double => Self::Date,
            Self::Date => Self::Auto,
        }
    }
}

/// 单列导入规划（纳入/排除 + 列名修订 + 目标类型覆写 + 预置涉密分级）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportColumnPlan {
    pub source_name: String,
    pub target_name: String,
    pub include: bool,
    #[serde(default)]
    pub type_override: ImportColumnTypeOverride,
    #[serde(default)]
    pub sensitivity_override: Option<SensitivityLevel>,
}

/// 入库前向量化数据清洗流水线开关（提交入库时由 DuckDB SQL 单趟执行，零额外内存开销）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ImportCleanOptions {
    /// 去除全部文本列的首尾 ASCII 与全角空格（TRIM）
    pub trim_whitespace: bool,
    /// 自动剔除所有选中列均为空/空白的杂音空行
    pub drop_empty_rows: bool,
    /// 将常见占位符（N/A、NULL、—、-、无）规范化为真 SQL NULL
    pub normalize_null_literals: bool,
    /// 按选中列全行去重（SELECT DISTINCT）
    pub deduplicate_rows: bool,
}

impl ImportCleanOptions {
    pub fn any_active(self) -> bool {
        self.trim_whitespace
            || self.drop_empty_rows
            || self.normalize_null_literals
            || self.deduplicate_rows
    }

    pub fn active_count(self) -> usize {
        usize::from(self.trim_whitespace)
            + usize::from(self.drop_empty_rows)
            + usize::from(self.normalize_null_literals)
            + usize::from(self.deduplicate_rows)
    }
}

/// 单张待入库暂存表（零向导先成象：静默加载至 temp 临时区，放弃零残留）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedImportTable {
    pub id: String,
    pub source_path: Option<PathBuf>,
    pub source_file_name: String,
    pub source_format: String,
    pub sheet_name: Option<String>,
    pub encoding_note: String,
    pub temp_table_name: String,
    pub target_table_name: String,
    pub target_schema: String,
    pub selected: bool,
    pub header_row_idx: usize,
    pub skipped_banner_rows: usize,
    pub supports_header_adjust: bool,
    #[serde(default)]
    pub storage_mode: ImportStorageMode,
    #[serde(default)]
    pub supports_zero_copy_link: bool,
    /// 若该暂存项源自外部零拷贝文件（Parquet / 大 CSV / JSON），记录 DuckDB 原生直读 SQL 表达式（如 `read_parquet(...)` / `read_csv(...)`）
    #[serde(default)]
    pub direct_reader_sql: Option<String>,
    pub row_count: u64,
    pub column_count: usize,
    pub columns: Vec<SheetColumn>,
    /// 逐列导入计划（纳入/排除、改名、类型覆写、密级预标）
    #[serde(default)]
    pub column_plans: Vec<ImportColumnPlan>,
    pub preview_headers: Vec<String>,
    pub preview_rows: Vec<Vec<String>>,
    pub has_secret_columns: bool,
    pub smart_notes: Vec<String>,
}

/// 需要输入密码的加密文件条目（密码本未命中时温和呈现，零报错弹窗）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedImportFile {
    pub id: String,
    pub path: PathBuf,
    pub file_name: String,
    pub last_error: Option<String>,
}

/// 导入暂存会话快照（一级待入库画卷 ⇄ 二级单表全屏深看闭环）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportSession {
    pub tables: Vec<StagedImportTable>,
    pub locked_files: Vec<LockedImportFile>,
    pub inspected_table_id: Option<String>,
    pub conflict_policy: ImportConflictPolicy,
    pub merge_into_single: bool,
    pub merged_table_name: String,
    pub add_source_column_on_merge: bool,
    /// 入库前数据清洗选项（去首尾空白 / 剔除空行 / 占位符归 NULL / 全行去重）
    #[serde(default)]
    pub clean_options: ImportCleanOptions,
}

/// 本机常用解密密码本脱敏条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultPasswordItem {
    pub id: i64,
    pub label: String,
    pub masked_preview: String,
    pub created_ts: i64,
}

/// 主空间宏观层级
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpatialStage {
    /// 库表总览空间（三态切换 + 最近打开置顶）
    Folio,
    /// 单表/查询视图空间（含可展开 SQL 舱 + 右侧列分布舱）
    Sheet,
    /// 零向导离线导入预演空间（一级待导画卷 ⇄ 二级全屏深看）
    ImportStaging,
    /// 对偶批量导出预演空间（与批量导入严格镜像：左虚拟清单 + 策略蓝图 | 右实时脱敏数据预演）
    ExportStaging,
    /// 偏好与涉密护栏页
    Control,
    /// 全屏沉浸式 Agent 协同空间
    AgentSpace,
}

/// 人机同权动作协议（Unified Action Bus）
#[derive(Debug, Clone)]
pub enum WorkbenchAction {
    OpenMemoryWorkspace,
    OpenUserDatabase { path: PathBuf, create: bool },
    SaveMemoryToUserDatabase { path: PathBuf },
    AttachExternalDatabase {
        path: PathBuf,
        alias: Option<String>,
        read_only: bool,
    },
    ToggleAttachedDatabaseMode { alias: String },
    DetachExternalDatabase { alias: String },

    CreateSchema { name: String },
    FocusTable { table: TableRef },
    RenameTable { table: TableRef, new_name: String },
    MoveTableToSchema { table: TableRef, target_schema: String },
    SoftDeleteTable { table: TableRef },
    RestoreLastDeletedTable,
    /// 将 `__aurry_stage` 影子草稿表原子转正至正式分区（覆盖同名表前自动留存撤回快照）
    PromoteShadowTable {
        table: TableRef,
        target_schema: String,
        overwrite: bool,
    },
    /// 一键清空 `__aurry_stage` 影子草稿分区（零残留）
    DiscardShadowSchema,

    /// 执行查询或自动拦截单表 UPDATE/DELETE 进入原地差异预演
    ExecuteSheetSql { sql: String, summary_tag: Option<String> },
    /// 百万行虚拟列表滑动窗口按需取数
    LoadSheetWindow { offset: u64, limit: u64 },
    /// 指定单列排序方向（AI / 显式指令调用，自动启用中文 ICU4X 拼音序）
    SortByColumn { column: String, descending: bool },
    /// 表头交互排序：普通点击为单列三态循环（升/降/取消），按住 Shift 点击为多重排序叠加/反转/移除
    ToggleColumnSort { column: String, multi: bool },
    /// 设置或清除单列漏斗筛选表达式（多列自动 AND 叠加）
    SetColumnFilter {
        column: String,
        expression: Option<String>,
    },
    /// 设置或清除全表放大镜跨列过滤关键词（无需指定列名，原地仅筛选出命中行，支持叠加列筛选与排序）
    SetGlobalTableFilter { query: Option<String> },
    /// 采纳前端流式全表筛选的结果页（与内核筛选共用同一查询编译器，含有序 rowid 索引，接管后不重扫）
    AdoptGlobalTableFilterResult { query: String, page: SheetPage },
    /// 清空当前所有列头漏斗筛选条件（含全局放大镜过滤）
    ClearColumnFilters,
    /// 手动切换列敏感分级（公开 / 敏感 / 涉密）并持久化至内务库
    SetColumnSensitivity {
        table: TableRef,
        column: String,
        level: SensitivityLevel,
    },
    /// 确认提交当前预演的 UPDATE/DELETE
    CommitPendingMutation,
    /// 将当前预演的修改另存为新表，原表丝毫无损
    MaterializePendingMutationAsTable { new_name: String },
    /// 放弃当前预演的 UPDATE/DELETE
    CancelPendingMutation,
    /// 一键撤回最近一次已提交的数据修改
    UndoLastMutation,
    ResetSheetToBaseTable,

    // ===== M3：纯 Rust 离线导入与防损导出闭环 =====
    /// 拖入/选择文件（或文件夹）进入零向导临时预演区
    StageImportFiles { paths: Vec<PathBuf> },
    /// 剪贴板文本（TSV/CSV）直接导入预演区
    StageClipboardText {
        text: String,
        suggested_name: Option<String>,
    },
    /// 尝试密码解密受保护的 Excel 文件（可选记入本机常用密码本）
    UnlockLockedImportFile {
        locked_id: String,
        password: String,
        remember_in_vault: bool,
    },
    /// 批量多口令矩阵解锁：一次将用户提供的全部候选口令（+ 本机密码本）全量尝试所有待解锁文件（支持嵌套加密包）
    UnlockAllLockedImportFiles {
        passwords: Vec<String>,
        remember_in_vault: bool,
    },
    /// 在预演画卷或全屏深看中微调单张待导表（目标表名、Schema、勾选状态、表头行号）
    UpdateStagedImport {
        id: String,
        target_name: Option<String>,
        target_schema: Option<String>,
        selected: Option<bool>,
        header_row_idx: Option<usize>,
    },
    /// 从当前待导入清单中移出单张表（同步清理其临时表，若清单清空则自动退出预演）
    RemoveStagedImport { id: String },
    /// 批量全选或取消全选所有待导入表
    ToggleAllStagedImports { selected: bool },
    /// 批量设置全部待导入表的目标分区（支持尚未存在的新分区，入库时自动创建）
    SetAllStagedImportSchema { target_schema: String },
    /// 切换单张外部文件表的入库方式（实体物理表 ⇄ 零拷贝外链视图）
    ToggleImportTableStorageMode { id: String },
    /// 切换二级「单表全屏深看」(`Some(id)`) 与一级「待导画卷」(`None`)
    InspectStagedTable { id: Option<String> },
    /// 调整本次导入冲突策略与多表纵向合并选项
    SetImportOptions {
        conflict_policy: Option<ImportConflictPolicy>,
        merge_into_single: Option<bool>,
        merged_table_name: Option<String>,
        add_source_column: Option<bool>,
    },
    /// 一键确认正式入库（将 temp 暂存表物化为正式表并写入血缘来源）
    CommitImportSession,
    /// 彻底放弃本次导入并清空 temp 暂存表（零残留）
    DiscardImportSession,
    /// 多格式防损导出当前查询/表格结果（XLSX / CSV / Parquet / JSON）
    ExportQueryResult {
        sql: String,
        target_path: PathBuf,
        options: ExportOptions,
    },
    /// 将多张表批量导出为单份多 Sheet Excel 工作簿
    ExportTablesToWorkbook {
        tables: Vec<TableRef>,
        target_path: PathBuf,
        mask_secret_columns: bool,
    },
    /// 将多条自定义查询 SQL（按 `(sheet_name, sql)` 顺序）导出为同一份多 Sheet Excel 交付工作簿
    ExportQueriesToWorkbook {
        sheets: Vec<(String, String)>,
        target_path: PathBuf,
        mask_secret_columns: bool,
    },
    /// 将多张选定表批量导出至目标文件夹（每表独立文件，支持 CSV / Parquet / JSON / XLSX）
    ExportTablesToDirectory {
        tables: Vec<TableRef>,
        target_dir: PathBuf,
        options: ExportOptions,
    },
    /// 本机常用解密密码本增删
    AddVaultPassword { label: String, password: String },
    RemoveVaultPassword { id: i64 },

    // ===== M4：AI 模型配置、涉密词库、业务记忆、个人口令与出境透视 =====
    UpdateLlmConfig {
        config: LlmConfig,
        /// `Some(new_key)` 写入/更新密钥，`None` 保持现有密钥不变
        api_key: Option<String>,
    },
    ClearLlmApiKey {
        provider_key: String,
    },
    AddCustomSecretTerm {
        term: String,
    },
    RemoveCustomSecretTerm {
        term: String,
    },
    AddWorkspaceMemory {
        scope: String,
        title: String,
        content: String,
    },
    RemoveWorkspaceMemory {
        id: i64,
    },
    SaveProceduralSkill {
        trigger: String,
        description: String,
        prompt_template: String,
    },
    /// 固化一条 0 Token 本地可复跑的 Python Workbench 自动化配方
    SavePythonRecipe {
        trigger: String,
        description: String,
        script: String,
    },
    RemoveProceduralSkill {
        id: i64,
    },
    ClearAirlockAuditLogs,

    /// 在空白内存工作台一键载入示例数据（纯内存，退出清零）
    SeedSampleAuditWorkspace,

    SwitchStage(SpatialStage),
    SetTheme(ThemePreference),
    SetFontScale(FontScale),
    SetUiFontSize(f32),
    SetEditorFontFamily(String),
    SetEditorFontSize(f32),
    SetChatFontSize(f32),
    SetAmbientPondEnabled(bool),
    SetReducedMotion(bool),
    SetUiDensity(UiDensity),
    SetFolioViewMode(FolioViewMode),
    SetSecurityPosture(SecurityPosture),
    SetAirlockComplianceTier(AirlockComplianceTier),
    SetAirlockKFloor(u32),
    /// 单列导入规划调整（排除列、重命名、类型覆写、涉密分级预标）
    UpdateStagedImportColumn {
        table_id: String,
        source_name: String,
        include: Option<bool>,
        target_name: Option<String>,
        type_override: Option<ImportColumnTypeOverride>,
        sensitivity_override: Option<Option<SensitivityLevel>>,
    },
    /// 单表全部导入列快捷批处理（全选/清空、全部强制文本、清洗列名空白换行）
    BatchUpdateStagedImportColumns {
        table_id: String,
        set_all_include: Option<bool>,
        set_all_varchar: bool,
        trim_header_names: bool,
    },
    /// 切换导入清洗流水线选项（去空白 / 去空行 / 占位符归 NULL / 去重）
    SetImportCleanOptions(ImportCleanOptions),
    /// 从待解锁队列移除单个加密文件
    RemoveLockedImportFile { id: String },
    /// 置顶或取消置顶核心数据表（持久化于内务库）
    TogglePinTable { table: TableRef },
    /// 设置或清空数据表的用户自定义业务备注
    SetTableNote { table: TableRef, note: String },
}
