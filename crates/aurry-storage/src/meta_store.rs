use std::path::{Path, PathBuf};
use anyhow::{Context, Result};
use aurry_proto::{
    AgentTelemetryEntry, AgentTelemetryKind, AirlockAuditRecord, AirlockComplianceTier,
    AppSettings, AuditReportFormat, AuditReportReceipt, CodeRunHistoryItem, FolioViewMode,
    FontScale, LlmConfig, PersistedAgentSessionRecord, ProceduralSkill, RecentUserDb,
    SecurityPosture, SensitivityLevel, SkillKind, TableRef, ThemePreference, UiDensity,
    VaultPasswordItem, WorkspaceMemoryItem,
};
use chrono::{DateTime, Local, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::EphemeralSecret;

const KEYCHAIN_SERVICE: &str = "com.aurry.v4.llm";
const KEYCHAIN_SENTINEL: &str = "__AURRY_KEYCHAIN_MANAGED__";

/// 内务与 Agent 遥测黑匣子副核（独立 SQLite + 系统原生钥匙串/凭据管理器托管，不生成任何隐式业务 `.duckdb`）
pub struct MetaStore {
    conn: Connection,
    use_system_keychain: bool,
}

impl MetaStore {
    pub fn open(path: Option<&Path>) -> Result<Self> {
        let use_system_keychain = path.is_some_and(|p| {
            let s = p.to_string_lossy();
            let lower = s.to_ascii_lowercase();
            !s.contains("/var/folders/")
                && !s.starts_with("/tmp/")
                && !s.starts_with("/private/tmp/")
                && !lower.contains("\\temp\\")
                && !lower.contains("/temp/")
        });
        let conn = match path {
            Some(p) => {
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Connection::open(p).with_context(|| format!("无法打开内务库: {}", p.display()))?
            }
            None => Connection::open_in_memory()?,
        };
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;

             CREATE TABLE IF NOT EXISTS kv_settings (
                 key TEXT PRIMARY KEY,
                 val TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS recent_user_dbs (
                 path TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 last_opened_ts INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS recent_tables (
                 db_key TEXT NOT NULL,
                 catalog_name TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 is_view INTEGER NOT NULL DEFAULT 0,
                 is_external INTEGER NOT NULL DEFAULT 0,
                 last_opened_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, catalog_name, schema_name, table_name)
             );

             CREATE TABLE IF NOT EXISTS table_provenance (
                 db_key TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 note TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, schema_name, table_name)
             );

             CREATE TABLE IF NOT EXISTS pinned_tables (
                 db_key TEXT NOT NULL,
                 catalog_name TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 pinned_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, catalog_name, schema_name, table_name)
             );

             CREATE TABLE IF NOT EXISTS table_user_notes (
                 db_key TEXT NOT NULL,
                 catalog_name TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 note TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, catalog_name, schema_name, table_name)
             );

             CREATE TABLE IF NOT EXISTS column_sensitivity_overrides (
                 db_key TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 column_name TEXT NOT NULL,
                 level TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, schema_name, table_name, column_name)
             );

             CREATE TABLE IF NOT EXISTS agent_telemetry_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 actor TEXT NOT NULL,
                 workspace_key TEXT NOT NULL,
                 active_table TEXT,
                 summary TEXT NOT NULL,
                 sql_or_payload TEXT,
                 error_detail TEXT,
                 row_count INTEGER,
                 elapsed_ms INTEGER
             );

             CREATE TABLE IF NOT EXISTS vault_passwords (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 label TEXT NOT NULL,
                 secret TEXT NOT NULL UNIQUE,
                 created_ts INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS llm_api_keys (
                 provider_key TEXT PRIMARY KEY,
                 api_key TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS workspace_memories (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 scope TEXT NOT NULL,
                 title TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_ts INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS procedural_skills (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 trigger TEXT NOT NULL UNIQUE,
                 description TEXT NOT NULL,
                 prompt_template TEXT NOT NULL,
                 kind TEXT NOT NULL DEFAULT 'prompt',
                 created_ts INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS airlock_outbound_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts INTEGER NOT NULL,
                 provider TEXT NOT NULL,
                 model TEXT NOT NULL,
                 posture TEXT NOT NULL,
                 endpoint TEXT NOT NULL,
                 blocked INTEGER NOT NULL DEFAULT 0,
                 block_reason TEXT,
                 fpe_count INTEGER NOT NULL DEFAULT 0,
                 entity_count INTEGER NOT NULL DEFAULT 0,
                 masked_payload_preview TEXT NOT NULL,
                 prev_hash TEXT NOT NULL,
                 entry_hash TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS attached_databases (
                 workspace_key TEXT NOT NULL,
                 alias TEXT NOT NULL,
                 path TEXT NOT NULL,
                 read_only INTEGER NOT NULL DEFAULT 1,
                 updated_ts INTEGER NOT NULL,
                 PRIMARY KEY (workspace_key, alias)
             );

             CREATE TABLE IF NOT EXISTS agent_conversations (
                 session_id TEXT PRIMARY KEY,
                 workspace_key TEXT NOT NULL,
                 workspace_label TEXT NOT NULL,
                 title TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL,
                 updated_label TEXT NOT NULL,
                 turn_count INTEGER NOT NULL DEFAULT 0,
                 turns_json TEXT NOT NULL,
                 brain_json TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_agent_conv_ws_ts
                 ON agent_conversations(workspace_key, updated_ts DESC);

             CREATE TABLE IF NOT EXISTS code_run_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 workspace_key TEXT NOT NULL,
                 mode TEXT NOT NULL,
                 code TEXT NOT NULL,
                 summary TEXT NOT NULL DEFAULT '',
                 elapsed_ms INTEGER NOT NULL DEFAULT 0,
                 ok INTEGER NOT NULL DEFAULT 1,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 created_ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_code_history_ws_ts
                 ON code_run_history(workspace_key, pinned DESC, created_ts DESC);",
        )?;
        // 兼容旧版 meta.sqlite 无损热升级：为 procedural_skills 自动补充 kind 列
        let _ = conn.execute(
            "ALTER TABLE procedural_skills ADD COLUMN kind TEXT NOT NULL DEFAULT 'prompt'",
            [],
        );
        Ok(Self {
            conn,
            use_system_keychain,
        })
    }

    /// 展示当前密钥托管引擎（生产环境优先使用系统原生钥匙串/凭据管理器，测试与沙箱环境自动隔离）
    pub fn keychain_backend_label(&self) -> &'static str {
        if self.use_system_keychain {
            #[cfg(target_os = "macos")]
            {
                "macOS 原生钥匙串 (Keychain)"
            }
            #[cfg(target_os = "windows")]
            {
                "Windows 原生凭据管理器"
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                "系统原生密钥链"
            }
        } else {
            "本机隔离密钥库 (SQLite)"
        }
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT val FROM kv_settings WHERE key = 'app_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => Ok(serde_json::from_str(&json).unwrap_or_default()),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO kv_settings (key, val) VALUES ('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![json],
        )?;
        Ok(())
    }

    pub fn patch_theme(&self, theme: ThemePreference) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.theme = theme;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_font_scale(&self, scale: FontScale) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.font_scale = scale;
        s.ui_font_size = match scale {
            FontScale::Standard => 13.0,
            FontScale::Relaxed => 14.5,
        };
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_ui_font_size(&self, size: f32) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.ui_font_size = size.clamp(11.0, 17.0);
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_editor_font_family(&self, family: String) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        let trimmed = family.trim();
        if !trimmed.is_empty() {
            s.editor_font_family = trimmed.to_string();
        }
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_editor_font_size(&self, size: f32) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.editor_font_size = size.clamp(11.0, 22.0);
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_chat_font_size(&self, size: f32) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.chat_font_size = size.clamp(12.0, 20.0);
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_ambient_pond_enabled(&self, enabled: bool) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.ambient_pond_enabled = enabled;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_reduced_motion(&self, enabled: bool) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.reduced_motion = enabled;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_ui_density(&self, density: UiDensity) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.ui_density = density;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_folio_view_mode(&self, mode: FolioViewMode) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.folio_view_mode = mode;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_security_posture(&self, posture: SecurityPosture) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.security_posture = posture;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_airlock_tier(&self, tier: AirlockComplianceTier) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.airlock_tier = tier;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_airlock_k_floor(&self, k: u32) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.airlock_k_floor = k.clamp(3, 50);
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn record_session_target(
        &self,
        user_db: Option<&Path>,
        focused_table: Option<&TableRef>,
    ) -> Result<()> {
        let mut s = self.load_settings()?;
        s.last_user_db = user_db.map(Path::to_path_buf);
        s.last_focused_table = if user_db.is_some() {
            focused_table.cloned()
        } else {
            None
        };
        self.save_settings(&s)?;

        if let Some(p) = user_db {
            let name = p
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("UNTITLED")
                .to_string();
            let now = Utc::now().timestamp();
            self.conn.execute(
                "INSERT INTO recent_user_dbs (path, name, last_opened_ts)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(path) DO UPDATE SET name = excluded.name, last_opened_ts = excluded.last_opened_ts",
                params![p.to_string_lossy().as_ref(), name, now],
            )?;
        }
        Ok(())
    }

    pub fn list_recent_user_dbs(&self, limit: usize) -> Result<Vec<RecentUserDb>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, name, last_opened_ts
             FROM recent_user_dbs
             ORDER BY last_opened_ts DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            let p: String = r.get(0)?;
            Ok(RecentUserDb {
                path: PathBuf::from(p),
                name: r.get(1)?,
                last_opened_ts: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// 记录最近打开的表（按微秒级单调时间戳排序，确保同秒切换顺序依然精准）
    pub fn record_recent_table(&self, db_key: &str, table: &TableRef) -> Result<()> {
        let now_micros = Utc::now().timestamp_micros();
        self.conn.execute(
            "INSERT INTO recent_tables (db_key, catalog_name, schema_name, table_name, is_view, is_external, last_opened_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(db_key, catalog_name, schema_name, table_name)
             DO UPDATE SET
                 is_view = excluded.is_view,
                 is_external = excluded.is_external,
                 last_opened_ts = excluded.last_opened_ts",
            params![
                db_key,
                &table.catalog,
                &table.schema,
                &table.name,
                table.is_view as i64,
                table.is_external as i64,
                now_micros,
            ],
        )?;
        Ok(())
    }

    pub fn remove_recent_table(&self, db_key: &str, table: &TableRef) -> Result<()> {
        self.conn.execute(
            "DELETE FROM recent_tables
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, &table.catalog, &table.schema, &table.name],
        )?;
        Ok(())
    }

    pub fn list_recent_tables(&self, db_key: &str, limit: usize) -> Result<Vec<TableRef>> {
        let mut stmt = self.conn.prepare(
            "SELECT catalog_name, schema_name, table_name, is_view, is_external
             FROM recent_tables
             WHERE db_key = ?1
             ORDER BY last_opened_ts DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![db_key, limit as i64], |r| {
            Ok(TableRef {
                catalog: r.get(0)?,
                schema: r.get(1)?,
                name: r.get(2)?,
                is_view: r.get::<_, i64>(3)? != 0,
                is_external: r.get::<_, i64>(4)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// 当内存库另存为正式用户库时，无缝迁移最近打开记录与字段密级标记
    pub fn migrate_memory_marks_to_db(&self, new_db_key: &str, new_catalog: &str) -> Result<()> {
        let _ = self.conn.execute(
            "INSERT OR REPLACE INTO table_provenance (db_key, schema_name, table_name, note, updated_ts)
             SELECT ?1, schema_name, table_name, note, updated_ts
             FROM table_provenance WHERE db_key = ':memory:'",
            params![new_db_key],
        );
        let _ = self.conn.execute(
            "INSERT OR REPLACE INTO column_sensitivity_overrides (db_key, schema_name, table_name, column_name, level, updated_ts)
             SELECT ?1, schema_name, table_name, column_name, level, updated_ts
             FROM column_sensitivity_overrides WHERE db_key = ':memory:'",
            params![new_db_key],
        );
        let _ = self.conn.execute(
            "INSERT OR REPLACE INTO recent_tables (db_key, catalog_name, schema_name, table_name, is_view, is_external, last_opened_ts)
             SELECT ?1, CASE WHEN is_external = 0 THEN ?2 ELSE catalog_name END, schema_name, table_name, is_view, is_external, last_opened_ts
             FROM recent_tables WHERE db_key = ':memory:'",
            params![new_db_key, new_catalog],
        );
        self.clear_memory_ephemeral_marks()?;
        Ok(())
    }

    pub fn set_provenance(
        &self,
        db_key: &str,
        schema: &str,
        table: &str,
        note: &str,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        self.conn.execute(
            "INSERT INTO table_provenance (db_key, schema_name, table_name, note, updated_ts)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(db_key, schema_name, table_name)
             DO UPDATE SET note = excluded.note, updated_ts = excluded.updated_ts",
            params![db_key, schema, table, note, now],
        )?;
        Ok(())
    }

    pub fn get_provenance(&self, db_key: &str, schema: &str, table: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT note FROM table_provenance
                 WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3",
                params![db_key, schema, table],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// 重命名表时原子迁移该表的来源血缘、列涉密覆写、置顶状态、自定义备注与最近打开记录（确保空气锁安全标记零丢失）
    pub fn rename_table_metadata(
        &self,
        db_key: &str,
        catalog: &str,
        schema: &str,
        old_table: &str,
        new_table: &str,
    ) -> Result<()> {
        if old_table == new_table {
            return Ok(());
        }
        let now = Utc::now().timestamp();
        self.conn.execute(
            "UPDATE OR REPLACE table_provenance
             SET table_name = ?4, updated_ts = ?5
             WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3",
            params![db_key, schema, old_table, new_table, now],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE column_sensitivity_overrides
             SET table_name = ?4, updated_ts = ?5
             WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3",
            params![db_key, schema, old_table, new_table, now],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE recent_tables
             SET table_name = ?5
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, schema, old_table, new_table],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE pinned_tables
             SET table_name = ?5
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, schema, old_table, new_table],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE table_user_notes
             SET table_name = ?5, updated_ts = ?6
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, schema, old_table, new_table, now],
        )?;
        Ok(())
    }

    /// 跨分区搬移表时同步原子迁移来源血缘、列涉密覆写、置顶状态、自定义备注与最近打开记录
    pub fn move_table_metadata(
        &self,
        db_key: &str,
        catalog: &str,
        old_schema: &str,
        new_schema: &str,
        table: &str,
    ) -> Result<()> {
        if old_schema == new_schema {
            return Ok(());
        }
        let now = Utc::now().timestamp();
        self.conn.execute(
            "UPDATE OR REPLACE table_provenance
             SET schema_name = ?4, updated_ts = ?5
             WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3",
            params![db_key, old_schema, table, new_schema, now],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE column_sensitivity_overrides
             SET schema_name = ?4, updated_ts = ?5
             WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3",
            params![db_key, old_schema, table, new_schema, now],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE recent_tables
             SET schema_name = ?5
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, old_schema, table, new_schema],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE pinned_tables
             SET schema_name = ?5
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, old_schema, table, new_schema],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE table_user_notes
             SET schema_name = ?5, updated_ts = ?6
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, catalog, old_schema, table, new_schema, now],
        )?;
        Ok(())
    }

    /// 切换指定表的置顶状态，返回切换后的最新置顶态
    pub fn toggle_pin_table(&self, db_key: &str, table: &TableRef) -> Result<bool> {
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pinned_tables
             WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
            params![db_key, table.catalog, table.schema, table.name],
            |r| r.get(0),
        )?;
        if exists > 0 {
            self.conn.execute(
                "DELETE FROM pinned_tables
                 WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
                params![db_key, table.catalog, table.schema, table.name],
            )?;
            Ok(false)
        } else {
            let now = Utc::now().timestamp();
            self.conn.execute(
                "INSERT OR REPLACE INTO pinned_tables (db_key, catalog_name, schema_name, table_name, pinned_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![db_key, table.catalog, table.schema, table.name, now],
            )?;
            Ok(true)
        }
    }

    pub fn list_pinned_tables(&self, db_key: &str) -> std::collections::HashSet<(String, String, String)> {
        let mut set = std::collections::HashSet::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT catalog_name, schema_name, table_name FROM pinned_tables WHERE db_key = ?1",
        ) && let Ok(rows) = stmt.query_map(params![db_key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        }) {
            for item in rows.flatten() {
                set.insert(item);
            }
        }
        set
    }

    pub fn set_table_user_note(&self, db_key: &str, table: &TableRef, note: &str) -> Result<()> {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            self.conn.execute(
                "DELETE FROM table_user_notes
                 WHERE db_key = ?1 AND catalog_name = ?2 AND schema_name = ?3 AND table_name = ?4",
                params![db_key, table.catalog, table.schema, table.name],
            )?;
        } else {
            let now = Utc::now().timestamp();
            self.conn.execute(
                "INSERT INTO table_user_notes (db_key, catalog_name, schema_name, table_name, note, updated_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(db_key, catalog_name, schema_name, table_name)
                 DO UPDATE SET note = excluded.note, updated_ts = excluded.updated_ts",
                params![db_key, table.catalog, table.schema, table.name, trimmed, now],
            )?;
        }
        Ok(())
    }

    pub fn list_all_table_user_notes(
        &self,
        db_key: &str,
    ) -> std::collections::HashMap<(String, String, String), String> {
        let mut map = std::collections::HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT catalog_name, schema_name, table_name, note FROM table_user_notes WHERE db_key = ?1",
        ) && let Ok(rows) = stmt.query_map(params![db_key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (cat, sc, tbl, note) in rows.flatten() {
                map.insert((cat, sc, tbl), note);
            }
        }
        map
    }

    /// 一次性批量读取当前库所有表来源备注（避免百表场景 N+1 SQLite 查询）
    pub fn list_all_provenance(
        &self,
        db_key: &str,
    ) -> std::collections::HashMap<(String, String), String> {
        let mut map = std::collections::HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT schema_name, table_name, note FROM table_provenance WHERE db_key = ?1",
        ) && let Ok(rows) = stmt.query_map(params![db_key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (sc, tbl, note) in rows.flatten() {
                map.insert((sc, tbl), note);
            }
        }
        map
    }

    pub fn set_column_sensitivity(
        &self,
        db_key: &str,
        schema: &str,
        table: &str,
        column: &str,
        level: SensitivityLevel,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        let raw = serde_json::to_string(&level)?;
        self.conn.execute(
            "INSERT INTO column_sensitivity_overrides (db_key, schema_name, table_name, column_name, level, updated_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(db_key, schema_name, table_name, column_name)
             DO UPDATE SET level = excluded.level, updated_ts = excluded.updated_ts",
            params![db_key, schema, table, column, raw, now],
        )?;
        Ok(())
    }

    pub fn get_column_sensitivity(
        &self,
        db_key: &str,
        schema: &str,
        table: &str,
        column: &str,
    ) -> Option<SensitivityLevel> {
        let raw: String = self
            .conn
            .query_row(
                "SELECT level FROM column_sensitivity_overrides
                 WHERE db_key = ?1 AND schema_name = ?2 AND table_name = ?3 AND column_name = ?4",
                params![db_key, schema, table, column],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()?;
        serde_json::from_str(&raw).ok()
    }

    /// 一次性批量读取当前库所有列敏感度覆写（百表 × 多列场景从数千次查询骤降为 1 次）
    pub fn list_all_column_sensitivities(
        &self,
        db_key: &str,
    ) -> std::collections::HashMap<(String, String, String), SensitivityLevel> {
        let mut map = std::collections::HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT schema_name, table_name, column_name, level
             FROM column_sensitivity_overrides
             WHERE db_key = ?1",
        ) && let Ok(rows) = stmt.query_map(params![db_key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (sc, tbl, col, raw) in rows.flatten() {
                if let Ok(level) = serde_json::from_str::<SensitivityLevel>(&raw) {
                    map.insert((sc, tbl, col), level);
                }
            }
        }
        map
    }

    /// 清理纯内存工作台退出时的临时内务标记与会话遥测（确保关闭后零残留）
    pub fn clear_memory_ephemeral_marks(&self) -> Result<()> {
        self.conn.execute(
            "DELETE FROM table_provenance WHERE db_key = ':memory:'",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM column_sensitivity_overrides WHERE db_key = ':memory:'",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM recent_tables WHERE db_key = ':memory:'",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM agent_telemetry_logs WHERE workspace_key = ':memory:'",
            [],
        )?;
        Ok(())
    }

    /// 写入专供后续大模型 / Agent 读取的结构化内部遥测黑匣子日志
    #[allow(clippy::too_many_arguments)]
    pub fn record_agent_telemetry(
        &self,
        kind: AgentTelemetryKind,
        actor: &str,
        workspace_key: &str,
        active_table: Option<&str>,
        summary: &str,
        sql_or_payload: Option<&str>,
        error_detail: Option<&str>,
        row_count: Option<u64>,
        elapsed_ms: Option<u64>,
    ) -> Result<i64> {
        let ts = Utc::now().timestamp_millis();
        let kind_json = serde_json::to_string(&kind)?;
        self.conn.execute(
            "INSERT INTO agent_telemetry_logs (
                ts, kind, actor, workspace_key, active_table, summary,
                sql_or_payload, error_detail, row_count, elapsed_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                ts,
                kind_json,
                actor,
                workspace_key,
                active_table,
                summary,
                sql_or_payload,
                error_detail,
                row_count.map(|v| v as i64),
                elapsed_ms.map(|v| v as i64),
            ],
        )?;
        let id = self.conn.last_insert_rowid();

        // 环形水位控制：仅保留最近 4000 条遥测记录，确保内务库恒定轻量
        if id % 200 == 0 {
            let _ = self.conn.execute(
                "DELETE FROM agent_telemetry_logs
                 WHERE id NOT IN (SELECT id FROM agent_telemetry_logs ORDER BY id DESC LIMIT 4000)",
                [],
            );
        }
        Ok(id)
    }

    /// 专供后续 M4 大模型 / Agent 检索最近上下文轨迹与报错现场的内部查询接口
    pub fn query_agent_telemetry(
        &self,
        workspace_key: Option<&str>,
        kind_filter: Option<AgentTelemetryKind>,
        limit: usize,
    ) -> Result<Vec<AgentTelemetryEntry>> {
        let mut sql = String::from(
            "SELECT id, ts, kind, actor, workspace_key, active_table, summary,
                    sql_or_payload, error_detail, row_count, elapsed_ms
             FROM agent_telemetry_logs WHERE 1 = 1",
        );
        let mut bind_vals: Vec<String> = Vec::new();
        if let Some(wk) = workspace_key {
            bind_vals.push(wk.to_string());
            sql.push_str(&format!(" AND workspace_key = ?{}", bind_vals.len()));
        }
        if let Some(kf) = kind_filter {
            bind_vals.push(serde_json::to_string(&kf)?);
            sql.push_str(&format!(" AND kind = ?{}", bind_vals.len()));
        }
        sql.push_str(&format!(" ORDER BY id DESC LIMIT {}", limit.max(1)));

        let mut stmt = self.conn.prepare(&sql)?;
        let params_iter = rusqlite::params_from_iter(bind_vals.iter());
        let rows = stmt.query_map(params_iter, |r| {
            let kind_raw: String = r.get(2)?;
            let kind: AgentTelemetryKind =
                serde_json::from_str(&kind_raw).unwrap_or(AgentTelemetryKind::WorkspaceLifecycle);
            Ok(AgentTelemetryEntry {
                id: r.get(0)?,
                ts: r.get(1)?,
                kind,
                actor: r.get(3)?,
                workspace_key: r.get(4)?,
                active_table: r.get(5)?,
                summary: r.get(6)?,
                sql_or_payload: r.get(7)?,
                error_detail: r.get(8)?,
                row_count: r.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
                elapsed_ms: r.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// 添加一条本机常用表格解密密码（去重保存；界面仅呈现脱敏掩码）
    pub fn add_vault_password(&self, label: &str, password: &str) -> Result<()> {
        let secret = password.trim();
        if secret.is_empty() {
            return Ok(());
        }
        let clean_label = if label.trim().is_empty() {
            "常用报表密码"
        } else {
            label.trim()
        };
        let now = Utc::now().timestamp();
        self.conn.execute(
            "INSERT INTO vault_passwords (label, secret, created_ts)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(secret) DO UPDATE SET label = excluded.label, created_ts = excluded.created_ts",
            params![clean_label, secret, now],
        )?;
        Ok(())
    }

    pub fn remove_vault_password(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM vault_passwords WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 供设置页展示的脱敏密码本清单（绝不暴露明文）
    pub fn list_vault_passwords_masked(&self) -> Result<Vec<VaultPasswordItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, secret, created_ts
             FROM vault_passwords
             ORDER BY created_ts DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let raw: String = r.get(2)?;
            let chars: Vec<char> = raw.chars().collect();
            let masked = if chars.len() <= 2 {
                "••••".to_string()
            } else {
                format!(
                    "{}••••{}",
                    chars[0],
                    chars[chars.len().saturating_sub(1)]
                )
            };
            Ok(VaultPasswordItem {
                id: r.get(0)?,
                label: r.get(1)?,
                masked_preview: masked,
                created_ts: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// 供纯内存 Excel 试密引擎调用的零残留密码列表（使用完毕析构自动 zeroize 清零）
    pub fn list_vault_password_secrets(&self) -> Result<Vec<EphemeralSecret>> {
        let mut stmt = self.conn.prepare(
            "SELECT secret FROM vault_passwords ORDER BY created_ts DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(EphemeralSecret::new(item?));
        }
        Ok(out)
    }

    // ===== M4：大模型配置、独立密钥隔离存储、业务记忆、个人口令与 SHA-256 出境审计链 =====

    pub fn patch_llm_config(&self, config: LlmConfig) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.llm_config = config;
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn add_custom_secret_term(&self, term: &str) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        let clean = term.trim().to_string();
        if !clean.is_empty() && !s.custom_secret_terms.iter().any(|t| t == &clean) {
            s.custom_secret_terms.push(clean);
            self.save_settings(&s)?;
        }
        Ok(s)
    }

    pub fn remove_custom_secret_term(&self, term: &str) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.custom_secret_terms.retain(|t| t != term);
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn set_llm_api_key(&self, provider_key: &str, raw_key: &str) -> Result<()> {
        let trimmed = raw_key.trim();
        if trimmed.is_empty() {
            return self.clear_llm_api_key(provider_key);
        }
        let now = Utc::now().timestamp();
        let stored_in_keychain = self.use_system_keychain
            && keyring::Entry::new(KEYCHAIN_SERVICE, provider_key)
                .and_then(|e| e.set_password(trimmed))
                .is_ok();
        let db_val = if stored_in_keychain {
            KEYCHAIN_SENTINEL
        } else {
            trimmed
        };
        self.conn.execute(
            "INSERT INTO llm_api_keys (provider_key, api_key, updated_ts)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider_key) DO UPDATE SET api_key = excluded.api_key, updated_ts = excluded.updated_ts",
            params![provider_key, db_val, now],
        )?;
        Ok(())
    }

    pub fn clear_llm_api_key(&self, provider_key: &str) -> Result<()> {
        if self.use_system_keychain
            && let Ok(entry) = keyring::Entry::new(KEYCHAIN_SERVICE, provider_key)
        {
            let _ = entry.delete_credential();
        }
        self.conn.execute(
            "DELETE FROM llm_api_keys WHERE provider_key = ?1",
            params![provider_key],
        )?;
        Ok(())
    }

    /// 获取掩码化 API Key（供 UI 展示，永不暴露明文）
    pub fn get_llm_api_key_masked(&self, provider_key: &str) -> Option<String> {
        let secret = self.get_llm_api_key_secret(provider_key)?;
        let raw = secret.expose();
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() <= 6 {
            Some("••••••".to_string())
        } else {
            let head: String = chars.iter().take(4).collect();
            let tail: String = chars[chars.len() - 4..].iter().collect();
            Some(format!("{}••••{}", head, tail))
        }
    }

    /// 供 `aurry-agent` 发起请求前读取零残留密钥（析构即 zeroize 清零；优先从 macOS 原生钥匙串读取）
    pub fn get_llm_api_key_secret(&self, provider_key: &str) -> Option<EphemeralSecret> {
        let db_val: Option<String> = self
            .conn
            .query_row(
                "SELECT api_key FROM llm_api_keys WHERE provider_key = ?1",
                params![provider_key],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();

        if self.use_system_keychain
            && matches!(db_val.as_deref(), Some(KEYCHAIN_SENTINEL) | None)
            && let Ok(entry) = keyring::Entry::new(KEYCHAIN_SERVICE, provider_key)
            && let Ok(pwd) = entry.get_password()
            && !pwd.trim().is_empty()
        {
            return Some(EphemeralSecret::new(pwd));
        }

        let raw = db_val?;
        if raw == KEYCHAIN_SENTINEL || raw.trim().is_empty() {
            None
        } else {
            Some(EphemeralSecret::new(raw))
        }
    }

    pub fn add_workspace_memory(&self, scope: &str, title: &str, content: &str) -> Result<i64> {
        let clean_title = title.trim();
        let clean_content = content.trim();
        if clean_content.is_empty() {
            anyhow::bail!("记忆内容不能为空");
        }
        let final_title = if clean_title.is_empty() {
            "业务口径"
        } else {
            clean_title
        };
        let final_scope = if scope.trim().is_empty() {
            "global"
        } else {
            scope.trim()
        };
        let now = Utc::now().timestamp();
        self.conn.execute(
            "INSERT INTO workspace_memories (scope, title, content, created_ts)
             VALUES (?1, ?2, ?3, ?4)",
            params![final_scope, final_title, clean_content, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn remove_workspace_memory(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM workspace_memories WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 列出对当前工作区生效的记忆（当前库专属 + 全局记忆）
    pub fn list_workspace_memories(&self, db_key: &str) -> Result<Vec<WorkspaceMemoryItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, scope, title, content, created_ts
             FROM workspace_memories
             WHERE scope = 'global' OR scope = ?1
             ORDER BY created_ts DESC, id DESC
             LIMIT 60",
        )?;
        let rows = stmt.query_map(params![db_key], |r| {
            Ok(WorkspaceMemoryItem {
                id: r.get(0)?,
                scope: r.get(1)?,
                title: r.get(2)?,
                content: r.get(3)?,
                created_ts: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn save_procedural_skill(
        &self,
        trigger: &str,
        description: &str,
        prompt_template: &str,
    ) -> Result<()> {
        self.save_procedural_skill_with_kind(trigger, description, prompt_template, SkillKind::Prompt)
    }

    pub fn save_procedural_skill_with_kind(
        &self,
        trigger: &str,
        description: &str,
        prompt_template: &str,
        kind: SkillKind,
    ) -> Result<()> {
        let raw_trig = trigger.trim();
        if raw_trig.is_empty() || prompt_template.trim().is_empty() {
            anyhow::bail!("口令名称与内容均不能为空");
        }
        let clean_trigger = if raw_trig.starts_with('/') {
            raw_trig.to_string()
        } else {
            format!("/{}", raw_trig)
        };
        let clean_desc = if description.trim().is_empty() {
            match kind {
                SkillKind::PythonRecipe => "0 Token Python 自动化配方",
                SkillKind::Prompt => "个人定制工作流口令",
            }
        } else {
            description.trim()
        };
        let now = Utc::now().timestamp();
        self.conn.execute(
            "INSERT INTO procedural_skills (trigger, description, prompt_template, kind, created_ts)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(trigger) DO UPDATE SET
                 description = excluded.description,
                 prompt_template = excluded.prompt_template,
                 kind = excluded.kind,
                 created_ts = excluded.created_ts",
            params![clean_trigger, clean_desc, prompt_template.trim(), kind.as_db_str(), now],
        )?;
        Ok(())
    }

    pub fn remove_procedural_skill(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM procedural_skills WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_procedural_skills(&self) -> Result<Vec<ProceduralSkill>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, trigger, description, prompt_template, kind, created_ts
             FROM procedural_skills
             ORDER BY created_ts DESC, id DESC
             LIMIT 50",
        )?;
        let rows = stmt.query_map([], |r| {
            let kind_str: String = r.get(4)?;
            Ok(ProceduralSkill {
                id: r.get(0)?,
                trigger: r.get(1)?,
                description: r.get(2)?,
                prompt_template: r.get(3)?,
                kind: SkillKind::from_db_str(&kind_str),
                created_ts: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    fn compute_airlock_hash(
        prev_hash: &str,
        ts: i64,
        provider: &str,
        model: &str,
        posture_json: &str,
        endpoint: &str,
        blocked: bool,
        fpe_count: usize,
        entity_count: usize,
        masked_preview: &str,
    ) -> String {
        let mut hasher = Sha256::new();
        hasher.update(prev_hash.as_bytes());
        hasher.update(b"|");
        hasher.update(ts.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(provider.as_bytes());
        hasher.update(b"|");
        hasher.update(model.as_bytes());
        hasher.update(b"|");
        hasher.update(posture_json.as_bytes());
        hasher.update(b"|");
        hasher.update(endpoint.as_bytes());
        hasher.update(b"|");
        hasher.update(if blocked { b"1" } else { b"0" });
        hasher.update(b"|");
        hasher.update(fpe_count.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(entity_count.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(masked_preview.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{:02x}", b);
        }
        hex
    }

    /// 写入第四道铁闸 SHA-256 防篡改出境透视记录
    #[allow(clippy::too_many_arguments)]
    pub fn record_airlock_audit(
        &self,
        provider: &str,
        model: &str,
        posture: SecurityPosture,
        endpoint: &str,
        blocked: bool,
        block_reason: Option<&str>,
        fpe_count: usize,
        entity_count: usize,
        masked_payload_preview: &str,
    ) -> Result<AirlockAuditRecord> {
        let ts = Utc::now().timestamp_millis();
        let posture_json = serde_json::to_string(&posture)?;
        let prev_hash: String = self
            .conn
            .query_row(
                "SELECT entry_hash FROM airlock_outbound_logs ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| "GENESIS".to_string());

        // 安全截断载荷预览（按字符边界截断至最多 1600 字符，严禁字节切片）
        let bounded_preview: String = masked_payload_preview.chars().take(1600).collect();
        let entry_hash = Self::compute_airlock_hash(
            &prev_hash,
            ts,
            provider,
            model,
            &posture_json,
            endpoint,
            blocked,
            fpe_count,
            entity_count,
            &bounded_preview,
        );

        self.conn.execute(
            "INSERT INTO airlock_outbound_logs (
                 ts, provider, model, posture, endpoint, blocked, block_reason,
                 fpe_count, entity_count, masked_payload_preview, prev_hash, entry_hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                ts,
                provider,
                model,
                posture_json,
                endpoint,
                blocked as i64,
                block_reason,
                fpe_count as i64,
                entity_count as i64,
                bounded_preview,
                prev_hash,
                entry_hash,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        Ok(AirlockAuditRecord {
            id,
            ts,
            provider: provider.to_string(),
            model: model.to_string(),
            posture,
            endpoint: endpoint.to_string(),
            blocked,
            block_reason: block_reason.map(str::to_string),
            fpe_count,
            entity_count,
            masked_payload_preview: bounded_preview,
            prev_hash,
            entry_hash,
        })
    }

    /// 查询最近出境报文透视记录并同步校验整条 SHA-256 哈希链是否完整未被篡改
    pub fn list_airlock_audit_logs(&self, limit: usize) -> Result<(Vec<AirlockAuditRecord>, bool)> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, provider, model, posture, endpoint, blocked, block_reason,
                    fpe_count, entity_count, masked_payload_preview, prev_hash, entry_hash
             FROM airlock_outbound_logs
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let posture_raw: String = r.get(4)?;
            let posture: SecurityPosture =
                serde_json::from_str(&posture_raw).unwrap_or(SecurityPosture::PublicAirlock);
            Ok((
                AirlockAuditRecord {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    provider: r.get(2)?,
                    model: r.get(3)?,
                    posture,
                    endpoint: r.get(5)?,
                    blocked: r.get::<_, i64>(6)? != 0,
                    block_reason: r.get(7)?,
                    fpe_count: r.get::<_, i64>(8)?.max(0) as usize,
                    entity_count: r.get::<_, i64>(9)?.max(0) as usize,
                    masked_payload_preview: r.get(10)?,
                    prev_hash: r.get(11)?,
                    entry_hash: r.get(12)?,
                },
                posture_raw,
            ))
        })?;

        let mut all = Vec::new();
        let mut expected_prev = "GENESIS".to_string();
        let mut chain_ok = true;
        for row in rows {
            let (rec, posture_raw) = row?;
            if rec.prev_hash != expected_prev {
                chain_ok = false;
            }
            let recomputed = Self::compute_airlock_hash(
                &rec.prev_hash,
                rec.ts,
                &rec.provider,
                &rec.model,
                &posture_raw,
                &rec.endpoint,
                rec.blocked,
                rec.fpe_count,
                rec.entity_count,
                &rec.masked_payload_preview,
            );
            if recomputed != rec.entry_hash {
                chain_ok = false;
            }
            expected_prev = rec.entry_hash.clone();
            all.push(rec);
        }

        all.reverse();
        all.truncate(limit.max(1));
        Ok((all, chain_ok))
    }

    pub fn clear_airlock_audit_logs(&self) -> Result<()> {
        self.conn.execute("DELETE FROM airlock_outbound_logs", [])?;
        Ok(())
    }

    /// 离线导出空气锁出境合规审计报告（仅包含已脱敏的网卡出境留痕与实时 SHA-256 哈希链核验结论，零明文落盘）
    pub fn export_airlock_audit_report(
        &self,
        target_dir: &Path,
        workspace_label: &str,
        posture: SecurityPosture,
        format: AuditReportFormat,
    ) -> Result<AuditReportReceipt> {
        let (mut records, chain_intact) = self.list_airlock_audit_logs(2_000)?;
        // list_airlock_audit_logs 按最新在前返回；合规报告按时间正序排列便于自 GENESIS 逐笔核对
        records.reverse();

        let total_fpe: usize = records.iter().map(|r| r.fpe_count).sum();
        let total_entity: usize = records.iter().map(|r| r.entity_count).sum();
        let blocked_count: usize = records.iter().filter(|r| r.blocked).count();
        let head_hash = records
            .first()
            .map(|r| r.entry_hash.clone())
            .unwrap_or_else(|| "GENESIS".to_string());
        let tail_hash = records
            .last()
            .map(|r| r.entry_hash.clone())
            .unwrap_or_else(|| "GENESIS".to_string());

        std::fs::create_dir_all(target_dir)
            .with_context(|| format!("创建审计报告目录失败：{}", target_dir.display()))?;
        let now = Local::now();
        let ts_slug = now.format("%Y%m%d_%H%M%S");
        let file_name = format!(
            "Aurry_空气锁合规审计报告_{}.{}",
            ts_slug,
            format.extension()
        );
        let target_path = target_dir.join(file_name);

        let content = match format {
            AuditReportFormat::Markdown => {
                let mut md = String::with_capacity(4096);
                let verdict = if chain_intact {
                    "完整无篡改 (SHA-256 PASS)"
                } else {
                    "警告：检测到链断裂或外部篡改 (TAMPER_DETECTED)"
                };
                md.push_str("# Aurry 空气锁出境合规审计报告\n\n");
                md.push_str(&format!("- **生成时间**：{}\n", now.format("%Y-%m-%d %H:%M:%S %:z")));
                md.push_str(&format!("- **当前工作区**：{}\n", workspace_label));
                md.push_str(&format!("- **当前安全态势**：{}\n", posture.badge_label()));
                md.push_str(&format!("- **哈希链实时核验**：{}\n", verdict));
                md.push_str(&format!(
                    "- **出境留痕统计**：共 {} 笔（阻断 {} 笔 · FF1 保格式置换 {} 处 · 实体代号置换 {} 处）\n",
                    records.len(),
                    blocked_count,
                    total_fpe,
                    total_entity
                ));
                md.push_str(&format!("- **起始摘要 (Head)**：`{}`\n", head_hash));
                md.push_str(&format!("- **末端摘要 (Tail)**：`{}`\n", tail_hash));
                md.push_str("- **声明**：本报告仅记录出境脱敏后的实际网络载荷摘要与链式哈希，不包含任何涉密原始明文。\n\n");

                if records.is_empty() {
                    md.push_str("_当前审计库尚无出境网络记录。_\n");
                } else {
                    md.push_str("## 出境明细（按时间正序）\n\n");
                    md.push_str("| # | 时间 | 态势 | 状态 | 供应商 / 模型 | FF1 | 代号 | 链式 SHA-256（前 16 位） | 脱敏出境摘要 |\n");
                    md.push_str("| ---: | --- | --- | --- | --- | ---: | ---: | --- | --- |\n");
                    for r in &records {
                        let dt = DateTime::<Utc>::from_timestamp(r.ts, 0)
                            .map(|u| u.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
                            .unwrap_or_else(|| r.ts.to_string());
                        let status = if r.blocked { "已阻断" } else { "已放行(脱敏)" };
                        let short_hash: String = r.entry_hash.chars().take(16).collect();
                        let preview_clean = r
                            .masked_payload_preview
                            .replace(['\r', '\n'], " ")
                            .replace('|', "\\|");
                        let preview_clip: String = preview_clean.chars().take(90).collect();
                        md.push_str(&format!(
                            "| {} | {} | {} | {} | {} / {} | {} | {} | `{}` | {} |\n",
                            r.id,
                            dt,
                            r.posture.badge_label(),
                            status,
                            r.provider.replace('|', "\\|"),
                            r.model.replace('|', "\\|"),
                            r.fpe_count,
                            r.entity_count,
                            short_hash,
                            preview_clip,
                        ));
                    }
                }
                md
            }
            AuditReportFormat::Json => {
                let payload = serde_json::json!({
                    "schema": "aurry.airlock.audit_report.v1",
                    "generated_at": now.to_rfc3339(),
                    "workspace": workspace_label,
                    "current_posture": posture,
                    "chain_intact": chain_intact,
                    "verdict": if chain_intact { "PASS" } else { "TAMPER_DETECTED" },
                    "summary": {
                        "record_count": records.len(),
                        "blocked_count": blocked_count,
                        "total_fpe_masked": total_fpe,
                        "total_entity_masked": total_entity,
                        "head_hash": head_hash,
                        "tail_hash": tail_hash,
                    },
                    "records": records,
                });
                serde_json::to_string_pretty(&payload)?
            }
        };

        std::fs::write(&target_path, content)
            .with_context(|| format!("写入合规审计报告失败：{}", target_path.display()))?;

        Ok(AuditReportReceipt {
            path: target_path,
            format,
            record_count: records.len(),
            chain_intact,
            total_fpe,
            total_entity,
        })
    }

    // ===== Phase 3：多 `.duckdb` 协同工作区挂载关系持久化 =====

    pub fn upsert_attached_database(
        &self,
        workspace_key: &str,
        alias: &str,
        path: &Path,
        read_only: bool,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        self.conn.execute(
            "INSERT INTO attached_databases (workspace_key, alias, path, read_only, updated_ts)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(workspace_key, alias) DO UPDATE SET
                 path = excluded.path,
                 read_only = excluded.read_only,
                 updated_ts = excluded.updated_ts",
            params![
                workspace_key,
                alias,
                path.to_string_lossy().as_ref(),
                if read_only { 1i64 } else { 0i64 },
                now
            ],
        )?;
        Ok(())
    }

    pub fn remove_attached_database(&self, workspace_key: &str, alias: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM attached_databases WHERE workspace_key = ?1 AND alias = ?2",
            params![workspace_key, alias],
        )?;
        Ok(())
    }

    pub fn list_attached_databases(&self, workspace_key: &str) -> Result<Vec<(String, PathBuf, bool)>> {
        let mut stmt = self.conn.prepare(
            "SELECT alias, path, read_only
             FROM attached_databases
             WHERE workspace_key = ?1
             ORDER BY updated_ts ASC, alias ASC",
        )?;
        let rows = stmt.query_map(params![workspace_key], |r| {
            let alias: String = r.get(0)?;
            let p: String = r.get(1)?;
            let ro: i64 = r.get(2)?;
            Ok((alias, PathBuf::from(p), ro != 0))
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn migrate_attached_databases(&self, from_key: &str, to_key: &str) -> Result<()> {
        let existing = self.list_attached_databases(from_key)?;
        for (alias, path, ro) in existing {
            let _ = self.upsert_attached_database(to_key, &alias, &path, ro);
        }
        self.conn.execute(
            "DELETE FROM attached_databases WHERE workspace_key = ?1",
            params![from_key],
        )?;
        Ok(())
    }

    // ===== 沉浸式 Agent 对话历史持久化（跨关闭/重启完整保留业务上下文与图表产物）=====

    pub fn save_agent_conversation(&self, record: &PersistedAgentSessionRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agent_conversations (
                 session_id, workspace_key, workspace_label, title,
                 updated_ts, updated_label, turn_count, turns_json, brain_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(session_id) DO UPDATE SET
                 workspace_key = excluded.workspace_key,
                 workspace_label = excluded.workspace_label,
                 title = excluded.title,
                 updated_ts = excluded.updated_ts,
                 updated_label = excluded.updated_label,
                 turn_count = excluded.turn_count,
                 turns_json = excluded.turns_json,
                 brain_json = excluded.brain_json",
            params![
                record.session_id,
                record.workspace_key,
                record.workspace_label,
                record.title,
                record.updated_ts,
                record.updated_label,
                record.turn_count as i64,
                record.turns_json,
                record.brain_json
            ],
        )?;
        Ok(())
    }

    /// 列出已保存的沉浸式对话（若传入 `prefer_workspace_key`，当前库对话优先排在最前，其他库历史仍完整保留可切换）
    pub fn list_agent_conversations(
        &self,
        prefer_workspace_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PersistedAgentSessionRecord>> {
        let mut out = Vec::new();
        let cap = limit.clamp(1, 200) as i64;
        if let Some(ws) = prefer_workspace_key {
            let mut stmt = self.conn.prepare(
                "SELECT session_id, workspace_key, workspace_label, title,
                        updated_ts, updated_label, turn_count, turns_json, brain_json
                 FROM agent_conversations
                 ORDER BY (workspace_key = ?1) DESC, updated_ts DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![ws, cap], |r| {
                Ok(PersistedAgentSessionRecord {
                    session_id: r.get(0)?,
                    workspace_key: r.get(1)?,
                    workspace_label: r.get(2)?,
                    title: r.get(3)?,
                    updated_ts: r.get(4)?,
                    updated_label: r.get(5)?,
                    turn_count: r.get::<_, i64>(6)?.max(0) as usize,
                    turns_json: r.get(7)?,
                    brain_json: r.get(8)?,
                })
            })?;
            for item in rows {
                out.push(item?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT session_id, workspace_key, workspace_label, title,
                        updated_ts, updated_label, turn_count, turns_json, brain_json
                 FROM agent_conversations
                 ORDER BY updated_ts DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![cap], |r| {
                Ok(PersistedAgentSessionRecord {
                    session_id: r.get(0)?,
                    workspace_key: r.get(1)?,
                    workspace_label: r.get(2)?,
                    title: r.get(3)?,
                    updated_ts: r.get(4)?,
                    updated_label: r.get(5)?,
                    turn_count: r.get::<_, i64>(6)?.max(0) as usize,
                    turns_json: r.get(7)?,
                    brain_json: r.get(8)?,
                })
            })?;
            for item in rows {
                out.push(item?);
            }
        }
        Ok(out)
    }

    pub fn delete_agent_conversation(&self, session_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM agent_conversations WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    pub fn migrate_agent_conversations(
        &self,
        from_key: &str,
        to_key: &str,
        new_label: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE agent_conversations
             SET workspace_key = ?2, workspace_label = ?3
             WHERE workspace_key = ?1",
            params![from_key, to_key, new_label],
        )?;
        Ok(())
    }

    // ===== SQL / Python 代码舱持久化运行历史与星标常用片段 =====

    /// 记录一次 SQL / Python 执行历史：若同库已有完全一致代码，则原地刷新时间与回执；非星标记录自动裁剪保留最新 60 条
    pub fn record_code_run(
        &self,
        workspace_key: &str,
        mode: &str,
        code: &str,
        summary: &str,
        elapsed_ms: u64,
        ok: bool,
    ) -> Result<i64> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().timestamp();
        let existing_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM code_run_history
                 WHERE workspace_key = ?1 AND mode = ?2 AND code = ?3
                 ORDER BY pinned DESC, id DESC LIMIT 1",
                params![workspace_key, mode, trimmed],
                |r| r.get(0),
            )
            .optional()?;

        let id = if let Some(eid) = existing_id {
            self.conn.execute(
                "UPDATE code_run_history
                 SET summary = ?1, elapsed_ms = ?2, ok = ?3, created_ts = ?4
                 WHERE id = ?5",
                params![summary, elapsed_ms as i64, if ok { 1i64 } else { 0i64 }, now, eid],
            )?;
            eid
        } else {
            self.conn.execute(
                "INSERT INTO code_run_history
                 (workspace_key, mode, code, summary, elapsed_ms, ok, pinned, created_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![
                    workspace_key,
                    mode,
                    trimmed,
                    summary,
                    elapsed_ms as i64,
                    if ok { 1i64 } else { 0i64 },
                    now
                ],
            )?;
            self.conn.last_insert_rowid()
        };

        // 仅裁剪非星标旧记录，保留全部星标常用片段 + 最新 60 条普通执行记录
        self.conn.execute(
            "DELETE FROM code_run_history
             WHERE workspace_key = ?1 AND pinned = 0 AND id NOT IN (
                 SELECT id FROM code_run_history
                 WHERE workspace_key = ?1 AND pinned = 0
                 ORDER BY created_ts DESC, id DESC
                 LIMIT 60
             )",
            params![workspace_key],
        )?;
        Ok(id)
    }

    /// 列出工作区 SQL/Python 运行历史（星标置顶 + 时间倒序）
    pub fn list_code_run_history(
        &self,
        workspace_key: &str,
        limit: usize,
    ) -> Result<Vec<CodeRunHistoryItem>> {
        let cap = limit.clamp(1, 200) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, mode, code, summary, elapsed_ms, ok, pinned, created_ts
             FROM code_run_history
             WHERE workspace_key = ?1
             ORDER BY pinned DESC, created_ts DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![workspace_key, cap], |r| {
            Ok(CodeRunHistoryItem {
                id: r.get(0)?,
                mode: r.get(1)?,
                code: r.get(2)?,
                summary: r.get(3)?,
                elapsed_ms: r.get::<_, i64>(4)?.max(0) as u64,
                ok: r.get::<_, i64>(5)? != 0,
                pinned: r.get::<_, i64>(6)? != 0,
                created_ts: r.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn toggle_pin_code_run(&self, id: i64) -> Result<bool> {
        let cur: Option<i64> = self
            .conn
            .query_row(
                "SELECT pinned FROM code_run_history WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let next = if cur.unwrap_or(0) == 0 { 1i64 } else { 0i64 };
        self.conn.execute(
            "UPDATE code_run_history SET pinned = ?1 WHERE id = ?2",
            params![next, id],
        )?;
        Ok(next != 0)
    }

    pub fn delete_code_run(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM code_run_history WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod code_history_tests {
    use super::*;

    #[test]
    fn code_run_history_dedups_stars_and_prunes_unpinned_at_60() -> Result<()> {
        let store = MetaStore::open(None)?;
        let ws = "ws_test";
        let first_id = store.record_code_run(ws, "sql", "SELECT 1;", "1 行", 5, true)?;
        let same_id = store.record_code_run(ws, "sql", "  SELECT 1;  ", "1 行（重跑）", 3, true)?;
        assert_eq!(first_id, same_id, "完全相同的代码应原地去重更新");

        assert!(store.toggle_pin_code_run(first_id)?);
        for i in 0..70 {
            store.record_code_run(
                ws,
                if i % 2 == 0 { "sql" } else { "python" },
                &format!("SELECT {}", i + 100),
                "ok",
                1,
                true,
            )?;
        }

        let items = store.list_code_run_history(ws, 120)?;
        assert_eq!(items.len(), 61, "应保留 1 条星标 + 最新 60 条非星标");
        assert_eq!(items[0].id, first_id, "星标记录必须始终置顶");
        assert!(items[0].pinned);

        store.delete_code_run(first_id)?;
        let after_del = store.list_code_run_history(ws, 120)?;
        assert_eq!(after_del.len(), 60);
        assert!(after_del.iter().all(|x| x.id != first_id));
        Ok(())
    }
}
