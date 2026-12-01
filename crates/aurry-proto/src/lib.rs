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
            Self::PublicAirlock => "脱敏保护",
            Self::TrustedIntranet => "内网直连",
            Self::OfflineAirgap => "纯离线熔断",
        }
    }
}

/// 器物主题模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreference {
    /// 宣纸浅色
    PaperLight,
    /// 曜石深色
    ObsidianDark,
}

/// 字号呼吸档位
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontScale {
    /// 标准档
    Standard,
    /// 舒展大字档（护眼 / 审阅）
    Relaxed,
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

/// 全屏册页画卷中单张表卡片的展示快照（含前 3 行 × 3 列微缩真表剪影）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolioTableCard {
    pub table_ref: TableRef,
    pub row_count: u64,
    pub column_count: usize,
    pub has_secret_columns: bool,
    /// 微缩真表剪影列头（最多前 3 列）
    pub preview_headers: Vec<String>,
    /// 微缩真表剪影列是否为数值右对齐
    pub preview_numeric: Vec<bool>,
    /// 微缩真表剪影列是否为涉密柔化列
    pub preview_secret: Vec<bool>,
    /// 微缩真表剪影行（最多前 3 行，涉密值已柔化如 `王··`）
    pub preview_rows: Vec<Vec<String>>,
    /// 身世来历小注（如“来自《3月台账.xls》”）
    pub provenance: Option<String>,
}

/// Schema 分区摘要（用于无框墨迹索引带）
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

/// 全屏数据账册列元数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetColumn {
    pub name: String,
    pub data_type: String,
    pub is_numeric: bool,
    pub sensitivity: SensitivityLevel,
}

impl SheetColumn {
    pub fn short_type_badge(&self) -> &'static str {
        let u = self.data_type.to_ascii_uppercase();
        if u.contains("DECIMAL") || u.contains("NUMERIC") || u.contains("DOUBLE") || u.contains("FLOAT") || u.contains("REAL") {
            "DEC"
        } else if u.contains("INT") {
            "INT"
        } else if u.contains("BOOL") {
            "BOOL"
        } else if u.contains("DATE") || u.contains("TIME") {
            "DATE"
        } else {
            "TXT"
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

/// 全屏数据账册滑动窗口结果（支持百万行虚拟滚动按需拉取）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetPage {
    pub sql: String,
    pub summary_tag: Option<String>,
    pub columns: Vec<SheetColumn>,
    pub rows: Vec<Vec<Option<String>>>,
    pub total_rows: u64,
    pub offset: u64,
    pub elapsed_ms: u64,
    pub sort_state: Option<SortState>,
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

/// 运行账本（统一审计与活动日志）条目
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LedgerCategory {
    DataChange,
    AiAction,
    SecurityAirlock,
    Anomaly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub id: i64,
    pub ts: i64,
    pub category: LedgerCategory,
    pub actor: String,
    pub summary: String,
    pub detail: Option<String>,
    pub sha256_chain: String,
}

/// 应用偏好设置快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemePreference,
    pub font_scale: FontScale,
    pub security_posture: SecurityPosture,
    pub last_user_db: Option<PathBuf>,
    pub last_focused_table: Option<TableRef>,
    pub custom_secret_terms: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::PaperLight,
            font_scale: FontScale::Standard,
            security_posture: SecurityPosture::PublicAirlock,
            last_user_db: None,
            last_focused_table: None,
            custom_secret_terms: Vec::new(),
        }
    }
}

/// 主空间宏观层级（一呼一吸 + 总控扉页）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpatialStage {
    /// 宏观：全屏册页画卷（库表与 Schema 索引）
    Folio,
    /// 微观：全屏数据账册（单表 / 查询视图 + 可掀开 SQL 舱）
    Sheet,
    /// 扉页：总控三栏页（涉密与护栏 / 模型与偏好 / 运行账本）
    Control,
}

/// 人机同权动作协议（Unified Action Bus）—— UI 点击与 AI Agent 工具共用唯一指令集
#[derive(Debug, Clone)]
pub enum WorkbenchAction {
    OpenMemoryWorkspace,
    OpenUserDatabase { path: PathBuf, create: bool },
    SaveMemoryToUserDatabase { path: PathBuf },
    AttachExternalDatabase { path: PathBuf, alias: Option<String> },
    DetachExternalDatabase { alias: String },

    CreateSchema { name: String },
    FocusTable { table: TableRef },
    RenameTable { table: TableRef, new_name: String },
    MoveTableToSchema { table: TableRef, target_schema: String },
    SoftDeleteTable { table: TableRef },
    RestoreLastDeletedTable,

    /// 执行查询或自动拦截单表 UPDATE/DELETE 进入原地差异预演
    ExecuteSheetSql { sql: String, summary_tag: Option<String> },
    /// 百万行虚拟列表滑动窗口按需取数（不重复扫描 COUNT）
    LoadSheetWindow { offset: u64, limit: u64 },
    /// 列头直排（中文列自动启用 ICU4X 拼音序，数值列按数值序）
    SortByColumn { column: String, descending: bool },
    /// 手动切换列敏感分级（公开 / 敏感 / 涉密）并持久化至内务库
    SetColumnSensitivity {
        table: TableRef,
        column: String,
        level: SensitivityLevel,
    },
    /// 确认提交当前预演的 UPDATE/DELETE（自动生成会话撤回快照）
    CommitPendingMutation,
    /// 将当前预演的修改另存为新表，原表丝毫无损
    MaterializePendingMutationAsTable { new_name: String },
    /// 放弃当前预演的 UPDATE/DELETE
    CancelPendingMutation,
    /// 一键撤回最近一次已提交的数据修改
    UndoLastMutation,
    ResetSheetToBaseTable,

    /// 将当前账册查询或全表结果零损极速导出为本地 CSV / Parquet / JSON 文件
    ExportQueryResult { sql: String, target_path: PathBuf },

    /// 在空白内存工作台一键铺设真实感中文审计示例数据（纯内存，关机即清零）
    SeedSampleAuditWorkspace,

    SwitchStage(SpatialStage),
    SetTheme(ThemePreference),
    SetFontScale(FontScale),
    SetSecurityPosture(SecurityPosture),
}
