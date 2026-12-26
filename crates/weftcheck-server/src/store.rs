//! The server's state database (SQLite, WAL): accounts, sessions, connections (passwords sealed), migrations,
//! jobs and their events, schedules, the audit log. Row data of migrated tables is never stored here.

use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

const SCHEMA: &str = r#"
CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'operator', 'viewer')),
    disabled INTEGER NOT NULL DEFAULT 0,
    must_change_password INTEGER NOT NULL DEFAULT 0,
    failed_logins INTEGER NOT NULL DEFAULT 0,
    locked_until INTEGER,
    created_at INTEGER NOT NULL,
    password_changed_at INTEGER NOT NULL
);
CREATE TABLE sessions (
    token_hash BLOB PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    csrf TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    ip TEXT,
    user_agent TEXT
);
CREATE TABLE connections (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    engine TEXT NOT NULL,
    url TEXT,
    path TEXT,
    schema_name TEXT,
    ledger_schema TEXT,
    tls TEXT,
    keyspaces TEXT,
    secret BLOB,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE migrations (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    source_id INTEGER NOT NULL REFERENCES connections (id),
    destination_id INTEGER NOT NULL REFERENCES connections (id),
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE jobs (
    id INTEGER PRIMARY KEY,
    migration_id INTEGER REFERENCES migrations (id) ON DELETE SET NULL,
    migration_name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('run', 'verify')),
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'verification_failed', 'failed', 'interrupted')),
    requested_by TEXT NOT NULL,
    schedule_id INTEGER,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    run_id TEXT,
    spec_hash TEXT,
    rows_written INTEGER,
    summary TEXT,
    report TEXT,
    error TEXT
);
CREATE INDEX jobs_by_migration ON jobs (migration_id, id);
CREATE INDEX jobs_by_status ON jobs (status);
CREATE TABLE job_events (
    job_id INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    level TEXT NOT NULL,
    name TEXT NOT NULL,
    fields TEXT NOT NULL,
    PRIMARY KEY (job_id, seq)
);
CREATE TABLE schedules (
    id INTEGER PRIMARY KEY,
    migration_id INTEGER NOT NULL REFERENCES migrations (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('run', 'verify')),
    interval_minutes INTEGER NOT NULL,
    enabled INTEGER NOT NULL,
    next_run_at INTEGER NOT NULL,
    last_job_id INTEGER,
    last_outcome TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE audit (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    actor TEXT,
    action TEXT NOT NULL,
    target TEXT,
    outcome TEXT NOT NULL,
    ip TEXT,
    detail TEXT
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(10))?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.pragma_update(None, "synchronous", "FULL")?;
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match v {
        0 => c.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = 2; COMMIT;"))?,
        // Version 2 added key-value connections' keyspaces (a JSON object of name → key prefix).
        1 => c.execute_batch(
            "BEGIN; ALTER TABLE connections ADD COLUMN keyspaces TEXT; PRAGMA user_version = 2; COMMIT;",
        )?,
        2 => {}
        _ => {
            return Err(rusqlite::Error::InvalidParameterName(format!(
                "state database version {v} is newer than this server (2)"
            )));
        }
    }
    Ok(c)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// RFC 3339 UTC of a Unix time.
pub fn iso(t: i64) -> String {
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = weftcheck_core::model::calendar::civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

pub fn iso_opt(t: Option<i64>) -> Option<String> {
    t.map(iso)
}

pub fn meta(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
}

pub fn set_meta(c: &Connection, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
    match value {
        Some(v) => c.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, v],
        )?,
        None => c.execute("DELETE FROM meta WHERE key = ?1", [key])?,
    };
    Ok(())
}

/// One audit record. `detail` must never contain a secret or row data.
pub struct Audit<'a> {
    pub actor: Option<&'a str>,
    pub action: &'a str,
    pub target: Option<String>,
    pub outcome: &'a str,
    pub ip: Option<&'a str>,
    pub detail: Option<String>,
}

pub fn audit(c: &Connection, a: Audit) {
    // An audit failure must not hide the action's own result; it is reported on stderr instead.
    if let Err(e) = c.execute(
        "INSERT INTO audit (at, actor, action, target, outcome, ip, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![now(), a.actor, a.action, a.target, a.outcome, a.ip, a.detail],
    ) {
        eprintln!("weftcheck-server: cannot write audit record {}: {e}", a.action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let c = open(&dir.path().join("s.db")).unwrap();
        drop(c);
        let c = open(&dir.path().join("s.db")).unwrap();
        set_meta(&c, "k", Some("v")).unwrap();
        assert_eq!(meta(&c, "k").unwrap().as_deref(), Some("v"));
        set_meta(&c, "k", None).unwrap();
        assert_eq!(meta(&c, "k").unwrap(), None);
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_798_243_200 + 3661), "2026-12-26T01:01:01Z");
    }

    #[test]
    fn version_1_databases_gain_keyspaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.db");
        let v1 = SCHEMA.replace("    keyspaces TEXT,\n", "");
        assert_ne!(v1, SCHEMA);
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("{v1} PRAGMA user_version = 1;"))
            .unwrap();
        let c = open(&path).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 2);
        c.execute(
            "INSERT INTO connections (name, engine, keyspaces, created_at, updated_at) VALUES ('k', 'redis', '{}', 0, 0)",
            [],
        )
        .unwrap();
        drop(c);
        open(&path).unwrap();
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 3)
            .unwrap();
        assert!(open(&path).is_err(), "a newer database is refused");
    }
}
