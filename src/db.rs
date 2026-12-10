//! Local SQLite persistence: users, practice sessions and exercise results.
//!
//! Schema changes are applied as numbered migrations tracked in SQLite's
//! `PRAGMA user_version`; foreign keys are enforced on every connection.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

/// Environment variable that overrides the database location.
pub const DB_ENV: &str = "VOCAL_FORGE_DB";

/// Ordered schema migrations. Index `i` upgrades `user_version` from `i` to `i + 1`.
/// Never edit an entry once released; append a new one instead.
const MIGRATIONS: &[&str] = &[
    // v1: initial schema.
    r#"
    CREATE TABLE users (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK (length(trim(name)) > 0),
        voice_type  TEXT,
        notes       TEXT,
        created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    );

    CREATE TABLE sessions (
        id          INTEGER PRIMARY KEY,
        user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        started_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        ended_at    TEXT
    );
    CREATE INDEX sessions_user ON sessions(user_id);

    CREATE TABLE exercise_results (
        id              INTEGER PRIMARY KEY,
        session_id      INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        kind            TEXT NOT NULL,
        lowest_hz       REAL,
        highest_hz      REAL,
        resonance_score REAL,
        completed       INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
        metrics         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metrics)),
        created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    );
    CREATE INDEX exercise_results_session ON exercise_results(session_id);
    CREATE INDEX exercise_results_kind ON exercise_results(kind);
    "#,
];

/// Latest schema version this build understands.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub voice_type: Option<String>,
    pub notes: Option<String>,
    pub created_at: String,
}

/// Fields for creating or updating a user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserInput {
    pub name: String,
    pub voice_type: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: i64,
    pub user_id: i64,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// A result to record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewResult {
    pub kind: String,
    pub lowest_hz: Option<f64>,
    pub highest_hz: Option<f64>,
    pub resonance_score: Option<f64>,
    pub completed: bool,
    pub metrics: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExerciseResult {
    pub id: i64,
    pub session_id: i64,
    pub kind: String,
    pub lowest_hz: Option<f64>,
    pub highest_hz: Option<f64>,
    pub resonance_score: Option<f64>,
    pub completed: bool,
    pub metrics: serde_json::Value,
    pub created_at: String,
}

/// Per-exercise counts for the history view.
#[derive(Debug, Clone, PartialEq)]
pub struct KindStats {
    pub kind: String,
    pub attempts: i64,
    pub completed: i64,
    pub last_at: String,
}

/// Aggregates for one user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserStats {
    pub sessions: i64,
    pub results: i64,
    pub best_lowest_hz: Option<f64>,
    pub best_highest_hz: Option<f64>,
    pub best_resonance: Option<f64>,
    pub by_kind: Vec<KindStats>,
}

/// Where the database lives: `$VOCAL_FORGE_DB` if set, otherwise
/// `<OS data dir>/vocal-forge.sqlite3` (e.g. `~/.local/share/vocal-forge/` on Linux).
pub fn default_db_path() -> Result<PathBuf> {
    resolve_db_path(std::env::var_os(DB_ENV))
}

/// [`default_db_path`] with the override passed in explicitly (an empty value is ignored).
pub fn resolve_db_path(override_path: Option<std::ffi::OsString>) -> Result<PathBuf> {
    if let Some(p) = override_path.filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let dirs = directories::ProjectDirs::from("dev", "shan-alexander", "vocal-forge")
        .context("could not determine a home/data directory for this user")?;
    Ok(dirs.data_dir().join("vocal-forge.sqlite3"))
}

pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating if needed) the database at `path` and migrate it.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating database directory {}", dir.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        // Wait (up to 5 s) rather than fail if another Vocal Forge window holds the lock.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    /// A private in-memory database (tests, or a fallback when the disk is unusable).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        let on: bool = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
        if !on {
            bail!("this SQLite build does not enforce foreign keys");
        }
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Current `user_version` of the open database.
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    fn migrate(&mut self) -> Result<()> {
        migrate_with(&mut self.conn, MIGRATIONS)
    }

    // ---- users -----------------------------------------------------------

    pub fn create_user(&self, input: &UserInput) -> Result<User> {
        let name = clean_name(&input.name)?;
        self.conn
            .execute(
                "INSERT INTO users (name, voice_type, notes) VALUES (?1, ?2, ?3)",
                params![
                    name,
                    blank_to_none(&input.voice_type),
                    blank_to_none(&input.notes)
                ],
            )
            .map_err(|e| friendly_unique(e, &name))?;
        self.get_user(self.conn.last_insert_rowid())?
            .context("user vanished after insert")
    }

    pub fn get_user(&self, id: i64) -> Result<Option<User>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, voice_type, notes, created_at FROM users WHERE id = ?1",
                [id],
                user_from_row,
            )
            .optional()?)
    }

    /// All users, alphabetically.
    pub fn list_users(&self) -> Result<Vec<User>> {
        let mut st = self.conn.prepare(
            "SELECT id, name, voice_type, notes, created_at FROM users ORDER BY name COLLATE NOCASE",
        )?;
        let rows = st.query_map([], user_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Update a user's fields. Returns `false` if no such user.
    pub fn update_user(&self, id: i64, input: &UserInput) -> Result<bool> {
        let name = clean_name(&input.name)?;
        let n = self
            .conn
            .execute(
                "UPDATE users SET name = ?2, voice_type = ?3, notes = ?4 WHERE id = ?1",
                params![
                    id,
                    name,
                    blank_to_none(&input.voice_type),
                    blank_to_none(&input.notes)
                ],
            )
            .map_err(|e| friendly_unique(e, &name))?;
        Ok(n == 1)
    }

    /// Delete a user and (via `ON DELETE CASCADE`) all their sessions and results.
    pub fn delete_user(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM users WHERE id = ?1", [id])? == 1)
    }

    /// The user with the most recent session, to reselect on startup.
    pub fn last_active_user_id(&self) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT user_id FROM sessions ORDER BY started_at DESC, id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    // ---- sessions --------------------------------------------------------

    pub fn start_session(&self, user_id: i64) -> Result<Session> {
        self.conn
            .execute("INSERT INTO sessions (user_id) VALUES (?1)", [user_id])
            .with_context(|| format!("starting a session for user {user_id}"))?;
        self.get_session(self.conn.last_insert_rowid())?
            .context("session vanished after insert")
    }

    pub fn get_session(&self, id: i64) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, user_id, started_at, ended_at FROM sessions WHERE id = ?1",
                [id],
                |r| {
                    Ok(Session {
                        id: r.get(0)?,
                        user_id: r.get(1)?,
                        started_at: r.get(2)?,
                        ended_at: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Stamp `ended_at` (only the first time). Returns `false` if already ended or missing.
    pub fn end_session(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE sessions SET ended_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ?1 AND ended_at IS NULL",
            [id],
        )? == 1)
    }

    /// Delete sessions that recorded no results (e.g. the app was opened and closed).
    pub fn prune_empty_sessions(&self, user_id: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM sessions WHERE user_id = ?1 AND ended_at IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM exercise_results r WHERE r.session_id = sessions.id)",
            [user_id],
        )?)
    }

    // ---- results ---------------------------------------------------------

    pub fn record_result(&self, session_id: i64, r: &NewResult) -> Result<ExerciseResult> {
        if r.kind.trim().is_empty() {
            bail!("a result needs an exercise kind");
        }
        let metrics = if r.metrics.is_null() {
            "{}".to_owned()
        } else {
            r.metrics.to_string()
        };
        self.conn.execute(
            "INSERT INTO exercise_results \
             (session_id, kind, lowest_hz, highest_hz, resonance_score, completed, metrics) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                session_id,
                r.kind,
                sane_hz(r.lowest_hz),
                sane_hz(r.highest_hz),
                r.resonance_score.filter(|v| v.is_finite()),
                r.completed,
                metrics
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.conn
            .query_row(
                &format!("{RESULT_SELECT} WHERE r.id = ?1"),
                [id],
                result_from_row,
            )
            .context("result vanished after insert")
    }

    /// Most recent results for a user, newest first.
    pub fn recent_results(&self, user_id: i64, limit: usize) -> Result<Vec<ExerciseResult>> {
        let mut st = self.conn.prepare(&format!(
            "{RESULT_SELECT} JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 ORDER BY r.created_at DESC, r.id DESC LIMIT ?2"
        ))?;
        let rows = st.query_map(params![user_id, limit as i64], result_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Bests and completion counts for the history view.
    pub fn user_stats(&self, user_id: i64) -> Result<UserStats> {
        let (sessions, results, lo, hi, res) = self.conn.query_row(
            "SELECT \
               (SELECT count(*) FROM sessions WHERE user_id = ?1), \
               count(r.id), min(r.lowest_hz), max(r.highest_hz), max(r.resonance_score) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1",
            [user_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                ))
            },
        )?;
        let mut st = self.conn.prepare(
            "SELECT r.kind, count(*), sum(r.completed), max(r.created_at) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 GROUP BY r.kind ORDER BY r.kind",
        )?;
        let by_kind = st
            .query_map([user_id], |r| {
                Ok(KindStats {
                    kind: r.get(0)?,
                    attempts: r.get(1)?,
                    completed: r.get(2)?,
                    last_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(UserStats {
            sessions,
            results,
            best_lowest_hz: lo,
            best_highest_hz: hi,
            best_resonance: res,
            by_kind,
        })
    }
}

/// Apply the not-yet-applied entries of `migrations` in order, each in its own
/// transaction together with its `user_version` bump, so a failed migration
/// leaves the database exactly as it was.
///
/// Migrations must not toggle `PRAGMA foreign_keys` (a no-op inside a
/// transaction); rebuild tables with the 12-step recipe without touching it.
fn migrate_with(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let latest = migrations.len() as i64;
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current < 0 {
        bail!("database reports an invalid schema version ({current}); it may be corrupt");
    }
    if current > latest {
        bail!(
            "database schema v{current} is newer than this build supports (v{latest}); \
             update Vocal Forge"
        );
    }
    for (i, sql) in migrations.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("applying migration v{}", i + 1))?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

/// Keep only finite, positive frequencies (NaN/∞ must never reach the database).
fn sane_hz(hz: Option<f64>) -> Option<f64> {
    hz.filter(|h| h.is_finite() && *h > 0.0 && *h < 100_000.0)
}

/// Longest profile name accepted, in characters.
pub const MAX_NAME_CHARS: usize = 60;

const RESULT_SELECT: &str = "SELECT r.id, r.session_id, r.kind, r.lowest_hz, r.highest_hz, \
     r.resonance_score, r.completed, r.metrics, r.created_at FROM exercise_results r";

fn user_from_row(r: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        name: r.get(1)?,
        voice_type: r.get(2)?,
        notes: r.get(3)?,
        created_at: r.get(4)?,
    })
}

fn result_from_row(r: &Row<'_>) -> rusqlite::Result<ExerciseResult> {
    let metrics: String = r.get(7)?;
    Ok(ExerciseResult {
        id: r.get(0)?,
        session_id: r.get(1)?,
        kind: r.get(2)?,
        lowest_hz: r.get(3)?,
        highest_hz: r.get(4)?,
        resonance_score: r.get(5)?,
        completed: r.get(6)?,
        metrics: serde_json::from_str(&metrics).unwrap_or(serde_json::Value::Null),
        created_at: r.get(8)?,
    })
}

fn clean_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() {
        bail!("name can't be empty");
    }
    if n.chars().count() > MAX_NAME_CHARS {
        bail!("name is too long (at most {MAX_NAME_CHARS} characters)");
    }
    Ok(n.to_owned())
}

fn blank_to_none(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn friendly_unique(e: rusqlite::Error, name: &str) -> anyhow::Error {
    if let rusqlite::Error::SqliteFailure(f, _) = &e
        && f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
    {
        return anyhow::anyhow!("a profile named \"{name}\" already exists");
    }
    e.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn db() -> Db {
        Db::open_in_memory().unwrap()
    }

    fn alice(db: &Db) -> User {
        db.create_user(&UserInput {
            name: "  Alice ".into(),
            voice_type: Some("Mezzo".into()),
            notes: Some("".into()),
        })
        .unwrap()
    }

    #[test]
    fn migrations_set_version_and_are_idempotent() {
        let dir = std::env::temp_dir().join(format!("vf-test-{}", std::process::id()));
        let path = dir.join("nested/vf.sqlite3");
        {
            let db = Db::open(&path).unwrap();
            assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
            alice(&db);
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.list_users().unwrap().len(), 1);
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_newer_schema() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        let err = Db::init(conn).err().unwrap().to_string();
        assert!(err.contains("newer"), "{err}");
    }

    #[test]
    fn user_crud() {
        let db = db();
        let a = alice(&db);
        assert_eq!(a.name, "Alice");
        assert_eq!(a.voice_type.as_deref(), Some("Mezzo"));
        assert_eq!(a.notes, None, "blank notes are stored as NULL");
        assert!(a.created_at.ends_with('Z'));

        let b = db
            .create_user(&UserInput {
                name: "bob".into(),
                ..Default::default()
            })
            .unwrap();
        let names: Vec<_> = db
            .list_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        assert_eq!(names, ["Alice", "bob"]);

        assert!(
            db.update_user(
                b.id,
                &UserInput {
                    name: "Bob".into(),
                    voice_type: Some("Baritone".into()),
                    notes: Some("warm up first".into()),
                },
            )
            .unwrap()
        );
        let b2 = db.get_user(b.id).unwrap().unwrap();
        assert_eq!(
            (
                b2.name.as_str(),
                b2.voice_type.as_deref(),
                b2.notes.as_deref()
            ),
            ("Bob", Some("Baritone"), Some("warm up first"))
        );
        assert_eq!(b2.created_at, b.created_at);

        assert!(
            !db.update_user(
                9999,
                &UserInput {
                    name: "x".into(),
                    ..Default::default()
                }
            )
            .unwrap()
        );
        assert!(db.delete_user(b.id).unwrap());
        assert!(!db.delete_user(b.id).unwrap());
        assert!(db.get_user(b.id).unwrap().is_none());
        assert_eq!(db.list_users().unwrap().len(), 1);
    }

    #[test]
    fn user_validation() {
        let db = db();
        alice(&db);
        let dup = db
            .create_user(&UserInput {
                name: "ALICE".into(),
                ..Default::default()
            })
            .unwrap_err()
            .to_string();
        assert!(dup.contains("already exists"), "{dup}");
        assert!(
            db.create_user(&UserInput {
                name: "   ".into(),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn session_logging_and_stats() {
        let db = db();
        let a = alice(&db);
        let s = db.start_session(a.id).unwrap();
        assert_eq!(s.user_id, a.id);
        assert!(s.ended_at.is_none());

        db.record_result(
            s.id,
            &NewResult {
                kind: "crescendo".into(),
                lowest_hz: Some(215.0),
                highest_hz: Some(225.0),
                completed: true,
                metrics: json!({"overall_score": 81.5}),
                ..Default::default()
            },
        )
        .unwrap();
        db.record_result(
            s.id,
            &NewResult {
                kind: "pitch_range".into(),
                lowest_hz: Some(130.8),
                highest_hz: Some(784.0),
                completed: true,
                ..Default::default()
            },
        )
        .unwrap();
        let s2 = db.start_session(a.id).unwrap();
        assert_eq!(db.last_active_user_id().unwrap(), Some(a.id));
        let r = db
            .record_result(
                s2.id,
                &NewResult {
                    kind: "crescendo".into(),
                    resonance_score: Some(0.4),
                    completed: false,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.metrics, json!({}));
        assert!(!r.completed);

        assert!(db.end_session(s.id).unwrap());
        assert!(!db.end_session(s.id).unwrap(), "ending twice is a no-op");
        assert!(db.get_session(s.id).unwrap().unwrap().ended_at.is_some());

        let recent = db.recent_results(a.id, 10).unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].id, r.id, "newest first");
        assert_eq!(recent[2].metrics["overall_score"], json!(81.5));

        let st = db.user_stats(a.id).unwrap();
        assert_eq!((st.sessions, st.results), (2, 3));
        assert_eq!(st.best_lowest_hz, Some(130.8));
        assert_eq!(st.best_highest_hz, Some(784.0));
        assert_eq!(st.best_resonance, Some(0.4));
        let cres = st.by_kind.iter().find(|k| k.kind == "crescendo").unwrap();
        assert_eq!((cres.attempts, cres.completed), (2, 1));
    }

    #[test]
    fn saved_results_show_up_in_history_per_user() {
        let db = db();
        let a = db
            .create_user(&UserInput {
                name: "A".into(),
                ..Default::default()
            })
            .unwrap();
        let b = db
            .create_user(&UserInput {
                name: "B".into(),
                ..Default::default()
            })
            .unwrap();
        // A crescendo attempt saved the way the exercise screen saves it.
        let s = db.start_session(a.id).unwrap();
        let saved = db
            .record_result(
                s.id,
                &NewResult {
                    kind: "crescendo".into(),
                    lowest_hz: Some(194.0),
                    highest_hz: Some(199.0),
                    completed: true,
                    metrics: json!({"target_note": "G3", "overall_score": 88.0}),
                    ..Default::default()
                },
            )
            .unwrap();
        let sb = db.start_session(b.id).unwrap();
        db.record_result(
            sb.id,
            &NewResult {
                kind: "pitch_range".into(),
                lowest_hz: Some(90.0),
                highest_hz: Some(900.0),
                resonance_score: Some(0.9),
                completed: true,
                ..Default::default()
            },
        )
        .unwrap();

        let recent = db.recent_results(a.id, 50).unwrap();
        assert_eq!(recent.len(), 1, "only A's results");
        assert_eq!(recent[0].id, saved.id);
        assert_eq!(recent[0].metrics["overall_score"], json!(88.0));
        assert!(recent[0].created_at.ends_with('Z'));

        let st = db.user_stats(a.id).unwrap();
        assert_eq!((st.sessions, st.results), (1, 1));
        assert_eq!(
            (st.best_lowest_hz, st.best_highest_hz),
            (Some(194.0), Some(199.0))
        );
        assert_eq!(
            st.best_resonance, None,
            "B's resonance must not leak into A's stats"
        );
        assert_eq!(st.by_kind.len(), 1);
        assert_eq!(
            (
                st.by_kind[0].kind.as_str(),
                st.by_kind[0].attempts,
                st.by_kind[0].completed
            ),
            ("crescendo", 1, 1)
        );
        assert_eq!(db.user_stats(b.id).unwrap().best_highest_hz, Some(900.0));
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let db = db();
        assert!(db.start_session(42).is_err(), "no such user");
        assert!(
            db.record_result(
                42,
                &NewResult {
                    kind: "x".into(),
                    ..Default::default()
                }
            )
            .is_err(),
            "no such session"
        );
    }

    #[test]
    fn deleting_a_user_cascades() {
        let db = db();
        let a = alice(&db);
        let b = db
            .create_user(&UserInput {
                name: "Bob".into(),
                ..Default::default()
            })
            .unwrap();
        for u in [&a, &b] {
            let s = db.start_session(u.id).unwrap();
            db.record_result(
                s.id,
                &NewResult {
                    kind: "crescendo".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        db.delete_user(a.id).unwrap();
        let count = |sql: &str| -> i64 { db.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM sessions"), 1);
        assert_eq!(count("SELECT count(*) FROM exercise_results"), 1);
        assert_eq!(db.user_stats(b.id).unwrap().results, 1);
        assert_eq!(db.user_stats(a.id).unwrap(), UserStats::default());
    }

    #[test]
    fn prunes_only_empty_ended_sessions() {
        let db = db();
        let a = alice(&db);
        let empty = db.start_session(a.id).unwrap();
        let used = db.start_session(a.id).unwrap();
        let open = db.start_session(a.id).unwrap();
        db.record_result(
            used.id,
            &NewResult {
                kind: "crescendo".into(),
                ..Default::default()
            },
        )
        .unwrap();
        db.end_session(empty.id).unwrap();
        db.end_session(used.id).unwrap();
        assert_eq!(db.prune_empty_sessions(a.id).unwrap(), 1);
        assert!(db.get_session(empty.id).unwrap().is_none());
        assert!(db.get_session(used.id).unwrap().is_some());
        assert!(db.get_session(open.id).unwrap().is_some());
    }

    #[test]
    fn invalid_metrics_json_is_rejected_by_check() {
        let db = db();
        let a = alice(&db);
        let s = db.start_session(a.id).unwrap();
        let err = db.conn.execute(
            "INSERT INTO exercise_results (session_id, kind, metrics) VALUES (?1, 'x', 'not json')",
            [s.id],
        );
        assert!(err.is_err());
    }

    #[test]
    fn db_path_override() {
        let p = resolve_db_path(Some("/tmp/custom.sqlite3".into())).unwrap();
        assert_eq!(p, PathBuf::from("/tmp/custom.sqlite3"));
        let p = resolve_db_path(Some("".into())).unwrap();
        assert!(p.ends_with("vocal-forge.sqlite3"), "{}", p.display());
        let p = resolve_db_path(None).unwrap();
        assert!(p.ends_with("vocal-forge.sqlite3"), "{}", p.display());
    }

    #[test]
    fn negative_schema_version_is_rejected() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", -3).unwrap();
        let err = Db::init(conn).err().unwrap().to_string();
        assert!(err.contains("invalid schema version"), "{err}");
    }

    #[test]
    fn failed_migration_rolls_back_completely() {
        let mut conn = Connection::open_in_memory().unwrap();
        let good = "CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (1);";
        let bad = "CREATE TABLE b (x INTEGER); INSERT INTO nope VALUES (1);";
        migrate_with(&mut conn, &[good]).unwrap();
        let err = migrate_with(&mut conn, &[good, bad]).unwrap_err();
        assert!(format!("{err:#}").contains("migration v2"), "{err:#}");
        // v1 stands; v2's half-applied CREATE TABLE b was rolled back.
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
        let b_exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_exists, 0);
    }

    #[test]
    fn upgrades_preserve_existing_data_and_resume() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..1]).unwrap();
        conn.execute(
            "INSERT INTO users (name, voice_type) VALUES ('Old', 'Bass')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO sessions (user_id) VALUES (1)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO exercise_results (session_id, kind, completed) VALUES (1, 'crescendo', 1)",
            [],
        )
        .unwrap();
        // Run the full list (a no-op while only v1 exists, an upgrade once v2+ do).
        migrate_with(&mut conn, MIGRATIONS).unwrap();
        migrate_with(&mut conn, MIGRATIONS).unwrap(); // idempotent
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let (name, voice): (String, String) = conn
            .query_row("SELECT name, voice_type FROM users", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((name.as_str(), voice.as_str()), ("Old", "Bass"));
        let n: i64 = conn
            .query_row("SELECT count(*) FROM exercise_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn non_finite_frequencies_are_not_stored_and_names_are_capped() {
        let db = db();
        let a = alice(&db);
        let s = db.start_session(a.id).unwrap();
        let r = db
            .record_result(
                s.id,
                &NewResult {
                    kind: "x".into(),
                    lowest_hz: Some(f64::NAN),
                    highest_hz: Some(f64::INFINITY),
                    resonance_score: Some(f64::NAN),
                    metrics: json!({"v": null}),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            (r.lowest_hz, r.highest_hz, r.resonance_score),
            (None, None, None)
        );
        assert!(
            db.record_result(
                s.id,
                &NewResult {
                    kind: "  ".into(),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        assert!(
            db.create_user(&UserInput {
                name: long,
                ..Default::default()
            })
            .is_err()
        );
        let ok = "é".repeat(MAX_NAME_CHARS);
        assert!(
            db.create_user(&UserInput {
                name: ok,
                ..Default::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn corrupt_file_is_an_error_not_a_panic() {
        let dir = std::env::temp_dir().join(format!("vf-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.sqlite3");
        std::fs::write(
            &path,
            b"this is definitely not a sqlite database, just text",
        )
        .unwrap();
        assert!(Db::open(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_connections_share_one_file() {
        let dir = std::env::temp_dir().join(format!("vf-share-{}", std::process::id()));
        let path = dir.join("shared.sqlite3");
        let a = Db::open(&path).unwrap();
        let b = Db::open(&path).unwrap();
        alice(&a);
        assert_eq!(b.list_users().unwrap().len(), 1);
        drop((a, b));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
