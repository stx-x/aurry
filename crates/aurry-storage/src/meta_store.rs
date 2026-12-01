use std::path::{Path, PathBuf};
use anyhow::{Context, Result};
use aurry_proto::{
    AppSettings, FontScale, LedgerCategory, LedgerEntry, RecentUserDb, SecurityPosture,
    SensitivityLevel, TableRef, ThemePreference,
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// 内务与合规审计副核（独立 SQLite，绝不触碰或生成默认业务 DuckDB 库）
pub struct MetaStore {
    conn: Connection,
}

impl MetaStore {
    pub fn open(path: Option<&Path>) -> Result<Self> {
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

             CREATE TABLE IF NOT EXISTS table_provenance (
                 db_key TEXT NOT NULL,
                 schema_name TEXT NOT NULL,
                 table_name TEXT NOT NULL,
                 note TEXT NOT NULL,
                 updated_ts INTEGER NOT NULL,
                 PRIMARY KEY (db_key, schema_name, table_name)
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

             CREATE TABLE IF NOT EXISTS ledger_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts INTEGER NOT NULL,
                 category TEXT NOT NULL,
                 actor TEXT NOT NULL,
                 summary TEXT NOT NULL,
                 detail TEXT,
                 sha256_chain TEXT NOT NULL
             );",
        )?;
        Ok(Self { conn })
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
        self.save_settings(&s)?;
        Ok(s)
    }

    pub fn patch_security_posture(&self, posture: SecurityPosture) -> Result<AppSettings> {
        let mut s = self.load_settings()?;
        s.security_posture = posture;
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
                .unwrap_or("用户库")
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

    /// 清理纯内存工作台退出时的临时内务标记（确保关闭后零残留）
    pub fn clear_memory_ephemeral_marks(&self) -> Result<()> {
        self.conn.execute(
            "DELETE FROM table_provenance WHERE db_key = ':memory:'",
            [],
        )?;
        self.conn.execute(
            "DELETE FROM column_sensitivity_overrides WHERE db_key = ':memory:'",
            [],
        )?;
        Ok(())
    }

    /// 写入带 SHA-256 防篡改哈希链的运行账本条目（铁闸四）
    pub fn append_ledger(
        &self,
        category: LedgerCategory,
        actor: &str,
        summary: &str,
        detail: Option<&str>,
    ) -> Result<LedgerEntry> {
        let prev_hash: String = self
            .conn
            .query_row(
                "SELECT sha256_chain FROM ledger_logs ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| "GENESIS_AURRY_V4".to_string());

        let ts = Utc::now().timestamp();
        let cat_str = serde_json::to_string(&category)?;

        let mut hasher = Sha256::new();
        hasher.update(prev_hash.as_bytes());
        hasher.update(ts.to_string().as_bytes());
        hasher.update(cat_str.as_bytes());
        hasher.update(actor.as_bytes());
        hasher.update(summary.as_bytes());
        if let Some(d) = detail {
            hasher.update(d.as_bytes());
        }
        let digest = format!("{:x}", hasher.finalize());
        let short_chain = digest[..16].to_string();

        self.conn.execute(
            "INSERT INTO ledger_logs (ts, category, actor, summary, detail, sha256_chain)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ts, cat_str, actor, summary, detail, short_chain],
        )?;
        let id = self.conn.last_insert_rowid();

        Ok(LedgerEntry {
            id,
            ts,
            category,
            actor: actor.to_string(),
            summary: summary.to_string(),
            detail: detail.map(str::to_string),
            sha256_chain: short_chain,
        })
    }

    pub fn list_ledger(
        &self,
        category_filter: Option<LedgerCategory>,
        limit: usize,
    ) -> Result<Vec<LedgerEntry>> {
        self.search_ledger(category_filter, "", limit)
    }

    pub fn search_ledger(
        &self,
        category_filter: Option<LedgerCategory>,
        keyword: &str,
        limit: usize,
    ) -> Result<Vec<LedgerEntry>> {
        let kw = keyword.trim();
        let like_pat = format!("%{}%", kw);
        let mut out = Vec::new();

        if let Some(cat) = category_filter {
            let cat_str = serde_json::to_string(&cat)?;
            if kw.is_empty() {
                let mut stmt = self.conn.prepare(
                    "SELECT id, ts, category, actor, summary, detail, sha256_chain
                     FROM ledger_logs
                     WHERE category = ?1
                     ORDER BY id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![cat_str, limit as i64], Self::map_ledger_row)?;
                for r in rows {
                    out.push(r?);
                }
            } else {
                let mut stmt = self.conn.prepare(
                    "SELECT id, ts, category, actor, summary, detail, sha256_chain
                     FROM ledger_logs
                     WHERE category = ?1
                       AND (summary LIKE ?2 OR COALESCE(detail, '') LIKE ?2 OR actor LIKE ?2 OR sha256_chain LIKE ?2)
                     ORDER BY id DESC
                     LIMIT ?3",
                )?;
                let rows = stmt.query_map(
                    params![cat_str, like_pat, limit as i64],
                    Self::map_ledger_row,
                )?;
                for r in rows {
                    out.push(r?);
                }
            }
        } else if kw.is_empty() {
            let mut stmt = self.conn.prepare(
                "SELECT id, ts, category, actor, summary, detail, sha256_chain
                 FROM ledger_logs
                 ORDER BY id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], Self::map_ledger_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, ts, category, actor, summary, detail, sha256_chain
                 FROM ledger_logs
                 WHERE summary LIKE ?1 OR COALESCE(detail, '') LIKE ?1 OR actor LIKE ?1 OR sha256_chain LIKE ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![like_pat, limit as i64], Self::map_ledger_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// 逐条重算校验 SHA-256 审计哈希链完整性，返回 `(是否完整无篡改, 总记录数)`
    pub fn verify_ledger_integrity(&self) -> Result<(bool, usize)> {
        let mut stmt = self.conn.prepare(
            "SELECT ts, category, actor, summary, detail, sha256_chain
             FROM ledger_logs
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;

        let mut prev_hash = "GENESIS_AURRY_V4".to_string();
        let mut total = 0usize;
        for row in rows {
            let (ts, cat_str, actor, summary, detail, stored_chain) = row?;
            let mut hasher = Sha256::new();
            hasher.update(prev_hash.as_bytes());
            hasher.update(ts.to_string().as_bytes());
            hasher.update(cat_str.as_bytes());
            hasher.update(actor.as_bytes());
            hasher.update(summary.as_bytes());
            if let Some(ref d) = detail {
                hasher.update(d.as_bytes());
            }
            let digest = format!("{:x}", hasher.finalize());
            let expected = &digest[..16];
            if expected != stored_chain {
                return Ok((false, total));
            }
            prev_hash = stored_chain;
            total += 1;
        }
        Ok((true, total))
    }

    /// 导出完整带防篡改哈希链的审计报告 JSON
    pub fn export_ledger_json(&self, target_path: &Path) -> Result<usize> {
        let entries = self.search_ledger(None, "", 10_000)?;
        let (chain_valid, total_count) = self.verify_ledger_integrity()?;
        let payload = serde_json::json!({
            "product": "Aurry v4 Sovereign Audit Report",
            "exported_at_utc": Utc::now().to_rfc3339(),
            "sha256_chain_intact": chain_valid,
            "total_records": total_count,
            "entries": entries,
        });
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target_path, serde_json::to_string_pretty(&payload)?)?;
        Ok(entries.len())
    }

    fn map_ledger_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LedgerEntry> {
        let cat_raw: String = r.get(2)?;
        let category: LedgerCategory =
            serde_json::from_str(&cat_raw).unwrap_or(LedgerCategory::DataChange);
        Ok(LedgerEntry {
            id: r.get(0)?,
            ts: r.get(1)?,
            category,
            actor: r.get(3)?,
            summary: r.get(4)?,
            detail: r.get(5)?,
            sha256_chain: r.get(6)?,
        })
    }
}
