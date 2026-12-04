use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use arc_swap::ArcSwap;
use aurry_proto::{
    ExportOptions, ExportReceipt, SensitivityLevel, SpatialStage, TableRef, WorkbenchAction,
};
use aurry_storage::{DuckReadConnections, EphemeralSecret};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{WorkbenchKernel, WorkbenchSnapshot};

/// 内核按主题发布的增量事件（供未来拆分的独立视图订阅，无需全局重绘）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelEvent {
    WorkspaceSwitched,
    CatalogChanged,
    SheetChanged,
    SettingsChanged,
    StageChanged(SpatialStage),
    AuditAppended,
    ImportChanged,
    ExportCompleted,
}

/// 将 `WorkbenchAction` 归类为对应的增量事件主题
pub fn classify_action_event(action: &WorkbenchAction) -> KernelEvent {
    match action {
        WorkbenchAction::OpenMemoryWorkspace
        | WorkbenchAction::OpenUserDatabase { .. }
        | WorkbenchAction::SaveMemoryToUserDatabase { .. }
        | WorkbenchAction::SeedSampleAuditWorkspace => KernelEvent::WorkspaceSwitched,

        WorkbenchAction::CreateSchema { .. }
        | WorkbenchAction::RenameTable { .. }
        | WorkbenchAction::MoveTableToSchema { .. }
        | WorkbenchAction::TogglePinTable { .. }
        | WorkbenchAction::SetTableNote { .. }
        | WorkbenchAction::SoftDeleteTable { .. }
        | WorkbenchAction::RestoreLastDeletedTable
        | WorkbenchAction::AttachExternalDatabase { .. }
        | WorkbenchAction::ToggleAttachedDatabaseMode { .. }
        | WorkbenchAction::DetachExternalDatabase { .. }
        | WorkbenchAction::PromoteShadowTable { .. }
        | WorkbenchAction::DiscardShadowSchema
        | WorkbenchAction::SetColumnSensitivity { .. } => KernelEvent::CatalogChanged,

        WorkbenchAction::FocusTable { .. }
        | WorkbenchAction::ExecuteSheetSql { .. }
        | WorkbenchAction::LoadSheetWindow { .. }
        | WorkbenchAction::SortByColumn { .. }
        | WorkbenchAction::ToggleColumnSort { .. }
        | WorkbenchAction::SetColumnFilter { .. }
        | WorkbenchAction::SetGlobalTableFilter { .. }
        | WorkbenchAction::AdoptGlobalTableFilterResult { .. }
        | WorkbenchAction::ClearColumnFilters
        | WorkbenchAction::CommitPendingMutation
        | WorkbenchAction::MaterializePendingMutationAsTable { .. }
        | WorkbenchAction::CancelPendingMutation
        | WorkbenchAction::UndoLastMutation
        | WorkbenchAction::ResetSheetToBaseTable => KernelEvent::SheetChanged,

        WorkbenchAction::SwitchStage(st) => KernelEvent::StageChanged(st.clone()),

        WorkbenchAction::StageImportFiles { .. }
        | WorkbenchAction::StageClipboardText { .. }
        | WorkbenchAction::UnlockLockedImportFile { .. }
        | WorkbenchAction::UnlockAllLockedImportFiles { .. }
        | WorkbenchAction::UpdateStagedImport { .. }
        | WorkbenchAction::UpdateStagedImportColumn { .. }
        | WorkbenchAction::BatchUpdateStagedImportColumns { .. }
        | WorkbenchAction::SetImportCleanOptions(_)
        | WorkbenchAction::RemoveLockedImportFile { .. }
        | WorkbenchAction::RemoveStagedImport { .. }
        | WorkbenchAction::ToggleAllStagedImports { .. }
        | WorkbenchAction::SetAllStagedImportSchema { .. }
        | WorkbenchAction::ToggleImportTableStorageMode { .. }
        | WorkbenchAction::InspectStagedTable { .. }
        | WorkbenchAction::SetImportOptions { .. }
        | WorkbenchAction::CommitImportSession
        | WorkbenchAction::DiscardImportSession => KernelEvent::ImportChanged,

        WorkbenchAction::ExportQueryResult { .. }
        | WorkbenchAction::ExportTablesToWorkbook { .. }
        | WorkbenchAction::ExportQueriesToWorkbook { .. }
        | WorkbenchAction::ExportTablesToDirectory { .. } => KernelEvent::ExportCompleted,

        WorkbenchAction::ClearAirlockAuditLogs => KernelEvent::AuditAppended,

        WorkbenchAction::AddVaultPassword { .. }
        | WorkbenchAction::RemoveVaultPassword { .. }
        | WorkbenchAction::UpdateLlmConfig { .. }
        | WorkbenchAction::ClearLlmApiKey { .. }
        | WorkbenchAction::AddCustomSecretTerm { .. }
        | WorkbenchAction::RemoveCustomSecretTerm { .. }
        | WorkbenchAction::AddWorkspaceMemory { .. }
        | WorkbenchAction::RemoveWorkspaceMemory { .. }
        | WorkbenchAction::SaveProceduralSkill { .. }
        | WorkbenchAction::SavePythonRecipe { .. }
        | WorkbenchAction::RemoveProceduralSkill { .. }
        | WorkbenchAction::SetTheme(_)
        | WorkbenchAction::SetFontScale(_)
        | WorkbenchAction::SetUiFontSize(_)
        | WorkbenchAction::SetEditorFontFamily(_)
        | WorkbenchAction::SetEditorFontSize(_)
        | WorkbenchAction::SetChatFontSize(_)
        | WorkbenchAction::SetAmbientPondEnabled(_)
        | WorkbenchAction::SetReducedMotion(_)
        | WorkbenchAction::SetUiDensity(_)
        | WorkbenchAction::SetFolioViewMode(_)
        | WorkbenchAction::SetSecurityPosture(_)
        | WorkbenchAction::SetAirlockComplianceTier(_)
        | WorkbenchAction::SetAirlockKFloor(_) => KernelEvent::SettingsChanged,
    }
}

type SensOverrideMap = HashMap<(String, String, String), SensitivityLevel>;

/// 发送给单写者 `KernelActor` 线程的指令信封
///
/// 并发不变量（Happens-Before 强一致性）：
/// 任何 `call` / `call_blocking` 的结果回执 `reply_tx.send(...)` 必须在 `write_busy = false`
/// 且全部无锁镜像（`needs_memory_close_prompt` / `read_pool` / `sens_overrides`）刷新完成**之后**发出，
/// 借由通道同步边保证调用方收到返回值瞬间 100% 看到最新镜像，彻底杜绝并发竞态窗口。
enum KernelJob {
    Exec {
        task: Box<dyn FnOnce(&mut WorkbenchKernel, &dyn Fn(&WorkbenchKernel)) + Send + 'static>,
    },
    FireAndForget {
        task: Box<dyn FnOnce(&mut WorkbenchKernel) + Send + 'static>,
        refresh_meta: bool,
    },
    Shutdown {
        ack: std::sync::mpsc::SyncSender<()>,
    },
}

/// Aurry 统一并发宪章核心：单写者 `KernelActor` + 无锁并发读池句柄
///
/// 架构铁律：
/// 1. `WorkbenchKernel`（及其主写 DuckDB 连接与 SQLite 元数据库）由专属 OS 线程 `aurry-kernel-actor` 独占所有权，
///    彻底消灭全仓 `Arc<Mutex<WorkbenchKernel>>` 与 UI 主线程阻塞死锁；
/// 2. 任意线程均可通过 `KernelHandle` 无锁 O(1) 读取 `latest_snapshot()`、`read_pool()`、`needs_memory_close_prompt()`，
///    并随时调用 `interrupt_ui / interrupt_agent / interrupt_export / interrupt_write / interrupt_all` 物理中断 DuckDB 算子；
/// 3. 写操作/DDL/状态变更一律经由 `tokio::sync::{mpsc, oneshot}` 异步发给单写者 Actor 串行执行；
/// 4. 纯只读导出（CSV/Parquet/JSON/XLSX）直接走独立 `export_conn`，绝不进 Actor 写队列，导出期间 UI 与其他读写 100% 畅通。
#[derive(Clone)]
pub struct KernelHandle {
    tx: mpsc::UnboundedSender<KernelJob>,
    latest_snapshot: Arc<ArcSwap<WorkbenchSnapshot>>,
    read_pool: Arc<ArcSwap<DuckReadConnections>>,
    sens_overrides: Arc<ArcSwap<SensOverrideMap>>,
    active_llm_secret: Arc<ArcSwap<Option<EphemeralSecret>>>,
    secret_entities: Arc<ArcSwap<Vec<(String, String)>>>,
    recent_human_actions: Arc<ArcSwap<Vec<String>>>,
    needs_memory_close_prompt: Arc<AtomicBool>,
    write_busy: Arc<AtomicBool>,
    pending_write_jobs: Arc<AtomicUsize>,
    agent_write_active: Arc<AtomicBool>,
    event_tx: broadcast::Sender<KernelEvent>,
}

impl KernelHandle {
    /// 启动专属单写者 `aurry-kernel-actor` OS 线程，独占托管 `WorkbenchKernel`
    pub fn spawn(kernel: WorkbenchKernel) -> Result<Self> {
        let init_snap = Arc::new(kernel.snapshot()?);
        let init_pool = kernel.read_pool().load_full();
        let init_sens = Arc::new(kernel.all_column_sensitivity_overrides());
        let init_secret = Arc::new(kernel.active_llm_api_key_secret());
        let init_secret_gen = kernel.llm_secret_generation();
        let init_entities = Arc::new(kernel.cached_secret_entities_opt().unwrap_or_default());
        let init_human_actions = Arc::new(kernel.recent_human_actions());
        let init_needs_prompt = kernel.needs_memory_close_prompt();

        let latest_snapshot = Arc::new(ArcSwap::from(init_snap));
        let read_pool = Arc::new(ArcSwap::from(init_pool));
        let sens_overrides = Arc::new(ArcSwap::from(init_sens));
        let active_llm_secret = Arc::new(ArcSwap::from(init_secret));
        let secret_entities = Arc::new(ArcSwap::from(init_entities));
        let recent_human_actions = Arc::new(ArcSwap::from(init_human_actions));
        let needs_memory_close_prompt = Arc::new(AtomicBool::new(init_needs_prompt));
        let write_busy = Arc::new(AtomicBool::new(false));
        let pending_write_jobs = Arc::new(AtomicUsize::new(0));
        let agent_write_active = Arc::new(AtomicBool::new(false));

        let (tx, mut rx) = mpsc::unbounded_channel::<KernelJob>();
        let (event_tx, _) = broadcast::channel::<KernelEvent>(128);

        let snap_ref = Arc::clone(&latest_snapshot);
        let pool_ref = Arc::clone(&read_pool);
        let sens_ref = Arc::clone(&sens_overrides);
        let secret_ref = Arc::clone(&active_llm_secret);
        let entities_ref = Arc::clone(&secret_entities);
        let human_ref = Arc::clone(&recent_human_actions);
        let prompt_ref = Arc::clone(&needs_memory_close_prompt);
        let busy_ref = Arc::clone(&write_busy);
        let pending_ref = Arc::clone(&pending_write_jobs);

        std::thread::Builder::new()
            .name("aurry-kernel-actor".into())
            .spawn(move || {
                let mut kernel = kernel;
                let last_secret_gen = std::sync::atomic::AtomicU64::new(init_secret_gen);
                let publish_mirrors = |k: &WorkbenchKernel| {
                    busy_ref.store(false, Ordering::Release);
                    prompt_ref.store(k.needs_memory_close_prompt(), Ordering::Release);
                    pool_ref.store(k.read_pool().load_full());
                    sens_ref.store(Arc::new(k.all_column_sensitivity_overrides()));
                    human_ref.store(Arc::new(k.recent_human_actions()));
                    match k.cached_secret_entities_opt() {
                        Some(ents) => entities_ref.store(Arc::new(ents)),
                        None => entities_ref.store(Arc::new(Vec::new())),
                    }
                    let cur_gen = k.llm_secret_generation();
                    if last_secret_gen.swap(cur_gen, Ordering::AcqRel) != cur_gen {
                        secret_ref.store(Arc::new(k.active_llm_api_key_secret()));
                    }
                    if let Some(fresh_settings) = k.take_dirty_settings() {
                        let cur = snap_ref.load_full();
                        let mut next = (*cur).clone();
                        next.settings = fresh_settings;
                        snap_ref.store(Arc::new(next));
                    }
                };
                while let Some(job) = rx.blocking_recv() {
                    match job {
                        KernelJob::Exec { task } => {
                            busy_ref.store(true, Ordering::Release);
                            task(&mut kernel, &publish_mirrors);
                            busy_ref.store(false, Ordering::Release);
                        }
                        KernelJob::FireAndForget { task, refresh_meta } => {
                            busy_ref.store(true, Ordering::Release);
                            task(&mut kernel);
                            if refresh_meta {
                                publish_mirrors(&kernel);
                            } else {
                                busy_ref.store(false, Ordering::Release);
                            }
                        }
                        KernelJob::Shutdown { ack } => {
                            let _ = kernel.shutdown();
                            prompt_ref.store(false, Ordering::Release);
                            busy_ref.store(false, Ordering::Release);
                            pending_ref.store(0, Ordering::Release);
                            let _ = ack.try_send(());
                            break;
                        }
                    }
                }
                // 全部 Handle 释放时的安全收尾
                let _ = kernel.shutdown();
                let _ = snap_ref;
            })
            .map_err(|e| anyhow!("启动单写者 KernelActor 线程失败：{}", e))?;

        Ok(Self {
            tx,
            latest_snapshot,
            read_pool,
            sens_overrides,
            active_llm_secret,
            secret_entities,
            recent_human_actions,
            needs_memory_close_prompt,
            write_busy,
            pending_write_jobs,
            agent_write_active,
            event_tx,
        })
    }

    /// 订阅内核增量主题事件（`CatalogChanged` / `SheetChanged` / `SettingsChanged` 等）
    pub fn subscribe_events(&self) -> broadcast::Receiver<KernelEvent> {
        self.event_tx.subscribe()
    }

    /// 向所有订阅者广播一条增量事件（无订阅者时零开销忽略）
    pub fn emit_event(&self, event: KernelEvent) {
        let _ = self.event_tx.send(event);
    }

    /// 无锁 O(1) 读取最近一次发布的界面态势快照（UI 主线程 0 阻塞）
    pub fn latest_snapshot(&self) -> Arc<WorkbenchSnapshot> {
        self.latest_snapshot.load_full()
    }

    /// 原子就地修补无锁快照镜像（供纯 UI 导航/偏好切换 0ms 即时生效后同步镜像，绝不产生陈旧快照覆盖）
    pub fn patch_latest_snapshot(&self, f: impl Fn(&mut WorkbenchSnapshot)) {
        self.latest_snapshot.rcu(|cur| {
            let mut next = (**cur).clone();
            f(&mut next);
            next
        });
    }

    /// 无锁 O(1) 读取当前活跃模型供应商的脱敏会话密钥（Agent Observe 零等待、绝不进写队列）
    pub fn active_llm_api_key_secret(&self) -> Option<EphemeralSecret> {
        self.active_llm_secret.load().as_ref().clone()
    }

    /// 无锁 O(1) 读取当前已预热的涉密实体词表
    pub fn cached_secret_entities(&self, max_terms: usize) -> Vec<(String, String)> {
        self.secret_entities
            .load()
            .iter()
            .take(max_terms)
            .cloned()
            .collect()
    }

    /// 由后台 `agent_conn` 只读采样后回填无锁涉密实体缓存（全程不进写队列）
    pub fn store_secret_entities(&self, entities: Vec<(String, String)>) {
        self.secret_entities.store(Arc::new(entities));
    }

    /// 无锁 O(1) 读取人类最近操作轨迹
    pub fn recent_human_actions(&self) -> Vec<String> {
        self.recent_human_actions.load().as_ref().clone()
    }

    /// 标记 Agent 当前是否正在调用可能占用 `KernelActor` 写通道的工具
    pub fn set_agent_write_active(&self, active: bool) {
        self.agent_write_active.store(active, Ordering::Release);
    }

    pub fn is_agent_write_active(&self) -> bool {
        self.agent_write_active.load(Ordering::Acquire)
    }

    /// 无锁 O(1) 获取 DuckDB 三通道只读并发池 + 全连接中断总线
    pub fn read_pool(&self) -> Arc<DuckReadConnections> {
        self.read_pool.load_full()
    }

    /// 无锁 O(1) 获取当前库全部手工列密级覆盖映射（供独立只读导出免锁查表）
    pub fn sensitivity_overrides(&self) -> Arc<SensOverrideMap> {
        self.sens_overrides.load_full()
    }

    /// 无锁 O(1) 聚合同名列最高敏感度映射（供 Agent / Python 只读查询零阻塞复用）
    pub fn column_highest_sensitivities(&self) -> HashMap<String, SensitivityLevel> {
        let sens_map = self.sens_overrides.load();
        let mut col_highest_sens: HashMap<String, SensitivityLevel> = HashMap::new();
        for ((_, _, col_name), &level) in sens_map.iter() {
            col_highest_sens
                .entry(col_name.clone())
                .and_modify(|cur| {
                    if matches!(level, SensitivityLevel::Secret)
                        || (matches!(level, SensitivityLevel::Sensitive)
                            && matches!(cur, SensitivityLevel::Public))
                    {
                        *cur = level;
                    }
                })
                .or_insert(level);
        }
        col_highest_sens
    }

    /// 无锁聚合全库已知涉密列名集合（人工标记为 Secret 的全部列 + 目录/当前页已检出的涉密列），
    /// 以及被人工显式降级为非涉密的列名集合，供 SQL AST 污点传播防别名绕过。
    pub fn known_secret_and_public_override_columns(
        &self,
    ) -> (
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    ) {
        let mut secrets = std::collections::HashSet::new();
        let mut explicit_non_secrets = std::collections::HashSet::new();
        let sens_map = self.sens_overrides.load();
        for ((_, _, col_name), &level) in sens_map.iter() {
            let key = col_name.to_ascii_lowercase();
            if level == SensitivityLevel::Secret {
                secrets.insert(key);
            } else {
                explicit_non_secrets.insert(key);
            }
        }
        // 只要存在任一表将该列人工标记为涉密，则不再将其视作全局公开覆盖
        explicit_non_secrets.retain(|k| !secrets.contains(k));

        let snap = self.latest_snapshot.load();
        for card in &snap.folio_cards {
            for (h, &is_sec) in card.preview_headers.iter().zip(card.preview_secret.iter()) {
                if is_sec {
                    let key = h.to_ascii_lowercase();
                    if !explicit_non_secrets.contains(&key) {
                        secrets.insert(key);
                    }
                }
            }
        }
        if let Some(ref page) = snap.sheet_page {
            for col in &page.columns {
                if col.sensitivity == SensitivityLevel::Secret {
                    let key = col.name.to_ascii_lowercase();
                    if !explicit_non_secrets.contains(&key) {
                        secrets.insert(key);
                    }
                }
            }
        }
        (secrets, explicit_non_secrets)
    }

    /// 无锁判断内存工作台是否存在未落盘表（关窗拦截回调 0 阻塞，彻底根除关窗假死）
    pub fn needs_memory_close_prompt(&self) -> bool {
        self.needs_memory_close_prompt.load(Ordering::Acquire)
    }

    /// 无锁判断单写者 Actor 当前是否正在执行重型写入/SQL
    pub fn is_write_busy(&self) -> bool {
        self.write_busy.load(Ordering::Acquire)
    }

    /// 无锁判断单写者 Actor 队列中是否仍有待完成或执行中的 `Exec` 写任务（顶栏任务胶囊单一事实来源，杜绝计时器卡死）
    pub fn has_pending_write_jobs(&self) -> bool {
        self.pending_write_jobs.load(Ordering::Acquire) > 0 || self.is_write_busy()
    }

    pub fn interrupt_ui(&self) {
        self.read_pool.load().interrupt_ui();
    }

    pub fn interrupt_agent(&self) {
        self.read_pool.load().interrupt_agent();
    }

    pub fn interrupt_export(&self) {
        self.read_pool.load().interrupt_export();
    }

    pub fn interrupt_write(&self) {
        self.read_pool.load().interrupt_write();
    }

    /// 无锁毫秒级掐断全部 4 条 DuckDB 连接的在途算子（一键停止任务 / 关窗退出）
    pub fn interrupt_all(&self) {
        self.read_pool.load().interrupt_all();
    }

    /// 异步向单写者 Actor 派发一个只读或写操作并 `.await` 回执（可在 GPUI `cx.spawn` 与 Tokio 中直接 `.await`）
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut WorkbenchKernel) -> T + Send + 'static,
    ) -> Result<T> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let pending = Arc::clone(&self.pending_write_jobs);
        pending.fetch_add(1, Ordering::AcqRel);
        let pending_done = Arc::clone(&pending);
        if self
            .tx
            .send(KernelJob::Exec {
                task: Box::new(move |k, publish_mirrors| {
                    let res = f(k);
                    publish_mirrors(k);
                    pending_done.fetch_sub(1, Ordering::AcqRel);
                    let _ = reply_tx.send(res);
                }),
            })
            .is_err()
        {
            pending.fetch_sub(1, Ordering::AcqRel);
            return Err(anyhow!("KernelActor 已关闭"));
        }
        reply_rx
            .await
            .map_err(|_| anyhow!("KernelActor 任务在返回前已终止"))
    }

    /// 同步阻塞调用（仅允许在专用阻塞工作线程或 RustPython 沙箱线程中调用；严禁在 GPUI UI 主线程或 Tokio async 线程调用！）
    pub fn call_blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut WorkbenchKernel) -> T + Send + 'static,
    ) -> Result<T> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let pending = Arc::clone(&self.pending_write_jobs);
        pending.fetch_add(1, Ordering::AcqRel);
        let pending_done = Arc::clone(&pending);
        if self
            .tx
            .send(KernelJob::Exec {
                task: Box::new(move |k, publish_mirrors| {
                    let res = f(k);
                    publish_mirrors(k);
                    pending_done.fetch_sub(1, Ordering::AcqRel);
                    let _ = reply_tx.send(res);
                }),
            })
            .is_err()
        {
            pending.fetch_sub(1, Ordering::AcqRel);
            return Err(anyhow!("KernelActor 已关闭"));
        }
        reply_rx
            .blocking_recv()
            .map_err(|_| anyhow!("KernelActor 任务在返回前已终止"))
    }

    /// 非阻塞即发即忘（用于静默遥测、后台精确行数回填、操作轨迹记录等无需等待回执的轻操作）
    pub fn fire_and_forget(
        &self,
        f: impl FnOnce(&mut WorkbenchKernel) + Send + 'static,
        refresh_meta: bool,
    ) {
        let _ = self.tx.send(KernelJob::FireAndForget {
            task: Box::new(f),
            refresh_meta,
        });
    }

    /// 异步派发一个 `WorkbenchAction` 并立刻返回最新快照与只读池，同时原子刷新 `latest_snapshot` 与增量事件总线
    pub async fn dispatch_and_snapshot(
        &self,
        action: WorkbenchAction,
        actor: impl Into<String>,
    ) -> Result<(WorkbenchSnapshot, Arc<DuckReadConnections>)> {
        let actor_owned = actor.into();
        let event = classify_action_event(&action);
        let snap_ref = Arc::clone(&self.latest_snapshot);
        let event_tx = self.event_tx.clone();
        self.call(move |k| {
            k.dispatch(action, &actor_owned)?;
            let snap = k.snapshot()?;
            snap_ref.store(Arc::new(snap.clone()));
            let _ = event_tx.send(event);
            let pool = k.read_pool().load_full();
            Ok::<_, anyhow::Error>((snap, pool))
        })
        .await?
    }

    /// 原子串行派发一组 `WorkbenchAction`（如批量迁移分区 / 批量移除表），仅在末尾生成一次快照并刷新镜像，
    /// 彻底避免前端循环调用 `apply_action` 触发 `LatestTask` 覆盖取消导致前序动作丢失！
    pub async fn dispatch_batch_and_snapshot(
        &self,
        actions: Vec<WorkbenchAction>,
        actor: impl Into<String>,
    ) -> Result<(WorkbenchSnapshot, Arc<DuckReadConnections>)> {
        let actor_owned = actor.into();
        let last_event = actions
            .last()
            .map(classify_action_event)
            .unwrap_or(KernelEvent::CatalogChanged);
        let snap_ref = Arc::clone(&self.latest_snapshot);
        let event_tx = self.event_tx.clone();
        self.call(move |k| {
            for act in actions {
                k.dispatch(act, &actor_owned)?;
            }
            let snap = k.snapshot()?;
            snap_ref.store(Arc::new(snap.clone()));
            let _ = event_tx.send(last_event);
            let pool = k.read_pool().load_full();
            Ok::<_, anyhow::Error>((snap, pool))
        })
        .await?
    }

    /// 异步拉取最新完整快照并原子刷新 `latest_snapshot`
    pub async fn snapshot(&self) -> Result<WorkbenchSnapshot> {
        let snap_ref = Arc::clone(&self.latest_snapshot);
        self.call(move |k| {
            let snap = k.snapshot()?;
            snap_ref.store(Arc::new(snap.clone()));
            Ok::<_, anyhow::Error>(snap)
        })
        .await?
    }

    /// 零写锁独立通道流式导出查询结果：
    /// 直接走 `export_conn`（自动抢占中断后台视图计数），**绝不进 KernelActor 写队列、绝不阻塞 UI 与其他操作**！
    pub fn export_query_independent(
        &self,
        sql: &str,
        target_path: &PathBuf,
        options: &ExportOptions,
        focused_table: Option<&TableRef>,
    ) -> Result<ExportReceipt> {
        let pool = self.read_pool();
        let sens_map = self.sensitivity_overrides();
        let focused = focused_table.cloned();
        let receipt = pool.export_query_on_pool(sql, target_path, options, move |col| {
            let t = focused.as_ref()?;
            sens_map
                .get(&(t.schema.clone(), t.name.clone(), col.to_string()))
                .copied()
        })?;
        let receipt_for_actor = receipt.clone();
        self.fire_and_forget(
            move |k| {
                k.record_export_receipt(receipt_for_actor, "用户");
            },
            false,
        );
        self.emit_event(KernelEvent::ExportCompleted);
        Ok(receipt)
    }

    /// 零写锁独立通道按指定维度列拆分导出（完整透传 `ExportOptions`，支持中途 `interrupt_export` 立即中止）
    #[allow(clippy::too_many_arguments)]
    pub fn export_query_split_by_column_independent(
        &self,
        sql: &str,
        split_column: &str,
        mode: aurry_proto::SplitExportMode,
        target_path_or_dir: &PathBuf,
        options: &ExportOptions,
        focused_table: Option<&TableRef>,
    ) -> Result<(ExportReceipt, usize)> {
        let pool = self.read_pool();
        let sens_map = self.sensitivity_overrides();
        let focused = focused_table.cloned();
        let (receipt, group_count) = pool.export_query_split_by_column_on_pool(
            sql,
            split_column,
            mode,
            target_path_or_dir,
            options,
            200,
            move |col_name| {
                if let Some(ref tbl) = focused
                    && let Some(lv) =
                        sens_map.get(&(tbl.schema.clone(), tbl.name.clone(), col_name.to_string()))
                {
                    return Some(*lv);
                }
                sens_map
                    .iter()
                    .find(|((_, _, c), _)| c == col_name)
                    .map(|(_, lv)| *lv)
            },
        )?;
        let receipt_for_actor = receipt.clone();
        self.fire_and_forget(
            move |k| {
                k.record_export_receipt(receipt_for_actor, "用户");
            },
            false,
        );
        self.emit_event(KernelEvent::ExportCompleted);
        Ok((receipt, group_count))
    }

    /// 零写锁独立通道批量导出多 Sheet Excel 工作簿（完整支持逐表列裁剪/别名/脱敏/排除涉密列/行数上限）
    pub fn export_tables_workbook_independent(
        &self,
        tables: &[TableRef],
        target_path: &PathBuf,
        base_options: &ExportOptions,
        per_table_plans: &HashMap<TableRef, Vec<aurry_proto::ExportColumnPlan>>,
    ) -> Result<ExportReceipt> {
        let pool = self.read_pool();
        let sens_map = self.sensitivity_overrides();
        let receipt = pool.export_tables_to_xlsx_workbook_on_pool(
            tables,
            target_path,
            base_options,
            per_table_plans,
            move |tbl, col| {
                sens_map
                    .get(&(tbl.schema.clone(), tbl.name.clone(), col.to_string()))
                    .copied()
            },
        )?;
        let receipt_for_actor = receipt.clone();
        self.fire_and_forget(
            move |k| {
                k.record_export_receipt(receipt_for_actor, "用户");
            },
            false,
        );
        self.emit_event(KernelEvent::ExportCompleted);
        Ok(receipt)
    }

    /// 零写锁独立通道批量导出多表到文件夹（完整支持编码/分隔符/压缩率/JSONL/列裁剪/逐列脱敏/排除涉密列/行数上限）
    pub fn export_tables_to_directory_independent(
        &self,
        tables: &[TableRef],
        target_dir: &PathBuf,
        base_options: &ExportOptions,
        per_table_plans: &HashMap<TableRef, Vec<aurry_proto::ExportColumnPlan>>,
    ) -> Result<ExportReceipt> {
        if tables.is_empty() {
            anyhow::bail!("请至少选择一张需要导出的数据表");
        }
        std::fs::create_dir_all(target_dir)?;
        let started = std::time::Instant::now();
        let pool = self.read_pool();
        let sens_map = self.sensitivity_overrides();
        let mut total_rows = 0u64;
        let mut max_cols = 0usize;
        let mut used_names = std::collections::HashSet::new();
        let format = base_options.format;

        for tbl in tables {
            let mut stem = aurry_storage::sanitize_table_name(&tbl.name);
            if stem.is_empty() {
                stem = "导出表".to_string();
            }
            if !used_names.insert(stem.to_lowercase()) {
                let mut suffix = 2usize;
                loop {
                    let cand = format!("{}_{}", stem, suffix);
                    if used_names.insert(cand.to_lowercase()) {
                        stem = cand;
                        break;
                    }
                    suffix += 1;
                }
            }
            let file_path = target_dir.join(format!("{}.{}", stem, format.extension()));
            let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
            let mut opts = base_options.clone();
            opts.sheet_name = Some(tbl.name.clone());
            if let Some(plans) = per_table_plans.get(tbl) {
                opts.column_plans = plans.clone();
            }
            let sc = tbl.schema.clone();
            let tn = tbl.name.clone();
            let r = pool.export_query_on_pool(&sql, &file_path, &opts, |col| {
                sens_map
                    .get(&(sc.clone(), tn.clone(), col.to_string()))
                    .copied()
            })?;
            total_rows = total_rows.saturating_add(r.row_count);
            max_cols = max_cols.max(r.col_count);
        }

        let receipt = ExportReceipt {
            path: target_dir.clone(),
            format,
            row_count: total_rows,
            col_count: max_cols,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
        let receipt_for_actor = receipt.clone();
        self.fire_and_forget(
            move |k| {
                k.record_export_receipt(receipt_for_actor, "用户");
            },
            false,
        );
        self.emit_event(KernelEvent::ExportCompleted);
        Ok(receipt)
    }

    /// 离线导出空气锁合规审计报告至桌面（MD / JSON，含实时 SHA-256 链校验结论；供 GPUI 后台线程同步调用）
    pub fn export_airlock_audit_report_to_desktop_blocking(
        &self,
        format: aurry_proto::AuditReportFormat,
    ) -> Result<aurry_proto::AuditReportReceipt> {
        self.call_blocking(move |k| k.export_airlock_audit_report_to_desktop(format))?
    }

    /// 异步持久化单条沉浸式 Agent 对话（即发即忘，零 UI 阻塞）
    pub fn save_agent_conversation_async(&self, record: aurry_proto::PersistedAgentSessionRecord) {
        self.fire_and_forget(
            move |k| {
                let _ = k.save_agent_conversation(&record);
            },
            false,
        );
    }

    /// 异步加载已保存的沉浸式对话列表
    pub async fn list_agent_conversations(
        &self,
        limit: usize,
    ) -> Result<Vec<aurry_proto::PersistedAgentSessionRecord>> {
        self.call(move |k| k.list_agent_conversations(limit)).await?
    }

    /// 启动阶段同步加载已保存的沉浸式对话列表（仅在构造 `AurryWorkspace` 前调用）
    pub fn list_agent_conversations_blocking(
        &self,
        limit: usize,
    ) -> Result<Vec<aurry_proto::PersistedAgentSessionRecord>> {
        self.call_blocking(move |k| k.list_agent_conversations(limit))?
    }

    /// 异步删除指定历史对话记录
    pub fn delete_agent_conversation_async(&self, session_id: String) {
        self.fire_and_forget(
            move |k| {
                let _ = k.delete_agent_conversation(&session_id);
            },
            false,
        );
    }

    /// 异步写入 SQL/Python 运行历史并返回刷新后的历史列表（零 UI 阻塞）
    pub async fn record_code_run_and_list(
        &self,
        mode: String,
        code: String,
        summary: String,
        elapsed_ms: u64,
        ok: bool,
    ) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        self.call(move |k| {
            let _ = k.record_code_run(&mode, &code, &summary, elapsed_ms, ok);
            k.list_code_run_history(80)
        })
        .await?
    }

    pub async fn list_code_run_history(
        &self,
        limit: usize,
    ) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        self.call(move |k| k.list_code_run_history(limit)).await?
    }

    pub fn list_code_run_history_blocking(
        &self,
        limit: usize,
    ) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        self.call_blocking(move |k| k.list_code_run_history(limit))?
    }

    pub async fn toggle_pin_code_run_and_list(
        &self,
        id: i64,
    ) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        self.call(move |k| {
            let _ = k.toggle_pin_code_run(id);
            k.list_code_run_history(80)
        })
        .await?
    }

    pub async fn delete_code_run_and_list(
        &self,
        id: i64,
    ) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        self.call(move |k| {
            let _ = k.delete_code_run(id);
            k.list_code_run_history(80)
        })
        .await?
    }

    /// 零写锁独立只读通道执行双表极速对账（支持随时中断，绝不阻塞 UI 与写队列）
    pub fn run_table_diff_independent(
        &self,
        left: &aurry_proto::TableRef,
        right: &aurry_proto::TableRef,
        keys: &[String],
        compare_cols: &[String],
        sample_limit: usize,
    ) -> Result<aurry_proto::TableDiffReport> {
        let pool = self.read_pool();
        pool.run_table_diff(left, right, keys, compare_cols, sample_limit)
    }

    /// 优雅且永不死锁的关机收尾：先物理中断全部 DuckDB 算子，再最多等待 2.5 秒完成 CHECKPOINT 落盘
    pub fn shutdown_graceful(&self) {
        self.interrupt_all();
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(KernelJob::Shutdown { ack: ack_tx }).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_millis(2500));
        }
    }
}
