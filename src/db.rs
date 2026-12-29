//! Local SQLite persistence: users, practice sessions and exercise results.
//!
//! Schema changes are applied as numbered migrations tracked in SQLite's
//! `PRAGMA user_version`; foreign keys are enforced on every connection.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::range::{Ends, History};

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
    // v2: per-user microphone calibration and a small key/value settings table.
    r#"
    ALTER TABLE users ADD COLUMN noise_floor_db REAL;
    ALTER TABLE users ADD COLUMN gate_db REAL;
    ALTER TABLE users ADD COLUMN calibrated_at TEXT;

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    "#,
    // v3: what range training heard beyond the touched notes, which stay in
    // exercise_results. Notes are MIDI numbers.
    r#"
    CREATE TABLE range_results (
        result_id   INTEGER PRIMARY KEY REFERENCES exercise_results(id) ON DELETE CASCADE,
        good_low    INTEGER,
        good_high   INTEGER,
        clean_low   INTEGER,
        clean_high  INTEGER
    );
    "#,
];

/// One day of a singer's range: the notes reached, and the notes held with
/// good quality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeDay {
    /// UTC date, `YYYY-MM-DD`.
    pub day: String,
    /// Furthest notes reached.
    pub touched: Ends,
    /// Furthest notes held with good quality.
    pub good: Ends,
}

/// The MIDI number nearest a stored frequency.
fn midi_of(hz: Option<f64>) -> Option<i32> {
    hz.map(|h| crate::notes::hz_to_midi(h as f32).round() as i32)
}

/// Latest schema version this build understands.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// A singer profile, with their optional microphone calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub voice_type: Option<String>,
    pub notes: Option<String>,
    pub created_at: String,
    /// Measured room/microphone noise floor in dBFS, if calibrated.
    pub noise_floor_db: Option<f64>,
    /// Loudness gate (dBFS) below which sound isn't treated as voice, if calibrated.
    pub gate_db: Option<f64>,
    /// When the calibration was taken (UTC ISO-8601).
    pub calibrated_at: Option<String>,
}

/// Fields for creating or updating a user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserInput {
    pub name: String,
    pub voice_type: Option<String>,
    pub notes: Option<String>,
}

/// A practice session: the span of time one singer was practising.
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

/// A stored exercise result.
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

/// The SQLite database: profiles, sessions, results, settings and progress queries.
pub struct Db {
    conn: Connection,
    /// Fixed UTC time for testing progress queries across days; `None` uses the real clock.
    #[cfg(test)]
    test_now: std::cell::RefCell<Option<String>>,
}

/// The singer's local calendar clock, read in one query so the day, hour and
/// weekday always agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalDateTime {
    /// Local calendar day number, the same numbering as [`Db::practice_days`].
    pub(crate) day: i64,
    pub(crate) hour: u32,
    pub(crate) weekday: u32,
}

impl Db {
    /// Current UTC time override; only unit tests substitute a fixed time.
    #[inline]
    fn progress_now(&self) -> Option<String> {
        #[cfg(test)]
        {
            self.test_now.borrow().clone()
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    /// Set the test clock to a local time, given as days after 2026-12-29 and a
    /// time of day. Returns the corresponding UTC timestamp.
    #[cfg(test)]
    pub(crate) fn set_test_local_time(&self, days: u32, hour: u32, minute: u32) -> String {
        let utc: String = self
            .conn
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', '2026-12-29 00:00:00', ?1, ?2, 'utc')",
                rusqlite::params![
                    format!("+{days} days"),
                    format!("+{} minutes", hour * 60 + minute)
                ],
                |r| r.get(0),
            )
            .unwrap();
        *self.test_now.borrow_mut() = Some(utc.clone());
        utc
    }

    /// Move a result to a fixed UTC timestamp.
    #[cfg(test)]
    pub(crate) fn set_test_result_time(&self, result_id: i64, utc: &str) {
        self.conn
            .execute(
                "UPDATE exercise_results SET created_at = ?1 WHERE id = ?2",
                rusqlite::params![utc, result_id],
            )
            .unwrap();
    }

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
        let mut db = Self {
            conn,
            #[cfg(test)]
            test_now: std::cell::RefCell::new(None),
        };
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

    /// Create a profile (names are unique, case-insensitively).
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

    /// Look up one profile by id.
    pub fn get_user(&self, id: i64) -> Result<Option<User>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, voice_type, notes, created_at, noise_floor_db, gate_db, calibrated_at FROM users WHERE id = ?1",
                [id],
                user_from_row,
            )
            .optional()?)
    }

    /// All users, alphabetically.
    pub fn list_users(&self) -> Result<Vec<User>> {
        let mut st = self.conn.prepare(
            "SELECT id, name, voice_type, notes, created_at, noise_floor_db, gate_db, calibrated_at FROM users ORDER BY name COLLATE NOCASE",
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

    /// Save (or clear, with `None`) a user's microphone calibration.
    /// Returns `false` if there is no such user.
    pub fn set_calibration(&self, user_id: i64, cal: Option<(f64, f64)>) -> Result<bool> {
        let n = match cal {
            Some((noise_floor_db, gate_db)) => {
                if !noise_floor_db.is_finite() || !gate_db.is_finite() {
                    bail!("calibration values must be finite numbers");
                }
                self.conn.execute(
                    "UPDATE users SET noise_floor_db = ?2, gate_db = ?3, \
                     calibrated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
                    params![user_id, noise_floor_db, gate_db],
                )?
            }
            None => self.conn.execute(
                "UPDATE users SET noise_floor_db = NULL, gate_db = NULL, calibrated_at = NULL \
                 WHERE id = ?1",
                [user_id],
            )?,
        };
        Ok(n == 1)
    }

    /// Read an app-wide setting.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Write (`Some`) or remove (`None`) an app-wide setting.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => self
                .conn
                .execute("DELETE FROM settings WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    // ---- progress ----------------------------------------------------------
    //
    // Every query here leaves out the demo voice's results; see SUNG.

    /// Local calendar days (as day numbers) on which the user finished at least
    /// one exercise, oldest first, plus today's day number. Uses SQLite's
    /// `localtime`, so "today" matches the singer's clock, not UTC.
    pub fn practice_days(&self, user_id: i64) -> Result<(Vec<i64>, i64)> {
        let today = self.local_datetime()?.day;
        let mut st = self.conn.prepare(&format!(
            "SELECT DISTINCT CAST(julianday(date(r.created_at, 'localtime')) AS INTEGER) AS d \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} AND r.completed = 1 ORDER BY d"
        ))?;
        let days = st
            .query_map([user_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((days, today))
    }

    /// Current and best streak of consecutive practice days.
    pub fn streaks(&self, user_id: i64) -> Result<Streaks> {
        let (days, today) = self.practice_days(user_id)?;
        Ok(streaks_from_days(&days, today))
    }

    /// Number of completed exercises on each of the last `n` local days, oldest
    /// first (the last entry is today).
    pub fn activity(&self, user_id: i64, n: usize) -> Result<Vec<u32>> {
        let (_, today) = self.practice_days(user_id)?;
        let mut counts = vec![0u32; n];
        let mut st = self.conn.prepare(&format!(
            "SELECT CAST(julianday(date(r.created_at, 'localtime')) AS INTEGER) AS d, count(*) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} AND r.completed = 1 GROUP BY d"
        ))?;
        for row in st.query_map([user_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?))
        })? {
            let (d, c) = row?;
            let ago = today - d;
            if (0..n as i64).contains(&ago) {
                counts[n - 1 - ago as usize] = c;
            }
        }
        Ok(counts)
    }

    /// Exercise kinds the user has completed today (local time).
    pub fn completed_today(&self, user_id: i64) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT DISTINCT r.kind FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} AND r.completed = 1 \
               AND date(r.created_at, 'localtime') = date(COALESCE(?2, 'now'), 'localtime')"
        ))?;
        Ok(st
            .query_map(params![user_id, self.progress_now()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The last `limit` overall scores (from `metrics.overall_score`) for one
    /// exercise, oldest first: the data behind a sparkline.
    pub fn score_history(&self, user_id: i64, kind: &str, limit: usize) -> Result<Vec<f64>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT score FROM ( \
               SELECT json_extract(r.metrics, '$.overall_score') AS score, r.created_at, r.id \
               FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
               WHERE s.user_id = ?1 AND {SUNG} AND r.kind = ?2 \
                 AND json_extract(r.metrics, '$.overall_score') IS NOT NULL \
               ORDER BY r.created_at DESC, r.id DESC LIMIT ?3) \
             ORDER BY created_at, id"
        ))?;
        Ok(st
            .query_map(params![user_id, kind, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The singer's local clock: `(hour 0–23, weekday 0–6 with 0 = Monday)`.
    pub fn local_clock(&self) -> Result<(u32, u32)> {
        let clock = self.local_datetime()?;
        Ok((clock.hour, clock.weekday))
    }

    /// Local day and clock from one cached statement. The progress screens read
    /// this on every frame, so it returns only numbers and reuses the statement.
    pub(crate) fn local_datetime(&self) -> Result<LocalDateTime> {
        let mut st = self.conn.prepare_cached(
            "SELECT CAST(julianday(date(COALESCE(?1, 'now'), 'localtime')) AS INTEGER), \
                    CAST(strftime('%H', COALESCE(?1, 'now'), 'localtime') AS INTEGER), \
                    (CAST(strftime('%w', COALESCE(?1, 'now'), 'localtime') AS INTEGER) + 6) % 7",
        )?;
        Ok(st.query_row([self.progress_now()], |r| {
            Ok(LocalDateTime {
                day: r.get(0)?,
                hour: r.get(1)?,
                weekday: r.get(2)?,
            })
        })?)
    }

    /// Best overall score per exercise kind for a user (kinds with no scored result are absent).
    pub fn best_scores(&self, user_id: i64) -> Result<std::collections::HashMap<String, f64>> {
        let mut st = self.conn.prepare(
            &format!("SELECT r.kind, max(json_extract(r.metrics, '$.overall_score')) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} AND json_extract(r.metrics, '$.overall_score') IS NOT NULL \
             GROUP BY r.kind"),
        )?;
        Ok(st
            .query_map([user_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Lowest and highest *held* notes ever recorded by the pitch-range exercise.
    pub fn range_bounds(&self, user_id: i64) -> Result<(Option<f64>, Option<f64>)> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT min(r.lowest_hz), max(r.highest_hz) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} AND r.kind = 'pitch_range'"
            ),
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    // ---- sessions --------------------------------------------------------

    /// Mark a session as ended now.
    pub fn start_session(&self, user_id: i64) -> Result<Session> {
        self.conn
            .execute("INSERT INTO sessions (user_id) VALUES (?1)", [user_id])
            .with_context(|| format!("starting a session for user {user_id}"))?;
        self.get_session(self.conn.last_insert_rowid())?
            .context("session vanished after insert")
    }

    /// Delete a user's sessions that ended without any results.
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

    // ---- range training --------------------------------------------------

    /// Record a range-training session: `r` carries the touched notes like any
    /// other result, `good` the notes held with good quality, and `clean` the
    /// furthest notes of clean rounds, which the next session resumes from.
    pub fn record_range_result(
        &self,
        session_id: i64,
        r: &NewResult,
        good: Ends,
        clean: Ends,
    ) -> Result<ExerciseResult> {
        let tx = self.conn.unchecked_transaction()?;
        let saved = self.record_result(session_id, r)?;
        tx.execute(
            "INSERT INTO range_results (result_id, good_low, good_high, clean_low, clean_high)              VALUES (?1, ?2, ?3, ?4, ?5)",
            params![saved.id, good.low, good.high, clean.low, clean.high],
        )?;
        tx.commit()?;
        Ok(saved)
    }

    /// What is known about one singer before they start the range exercise
    /// `kind`: their latest Pitch range measurement, and where their clean
    /// rounds last got to at each end.
    pub fn range_history(&self, user_id: i64, kind: &str) -> Result<History> {
        let measured = self
            .conn
            .query_row(
                &format!("SELECT r.lowest_hz, r.highest_hz FROM exercise_results r                  JOIN sessions s ON s.id = r.session_id                  WHERE s.user_id = ?1 AND {SUNG} AND r.kind = 'pitch_range' AND r.lowest_hz IS NOT NULL                  ORDER BY r.created_at DESC, r.id DESC LIMIT 1"),
                [user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .map_or(Ends::default(), |(lo, hi)| Ends {
                low: midi_of(lo),
                high: midi_of(hi),
            });
        // This exercise's own last clean note first, else any exercise's.
        let last = |column: &str| -> Result<Option<i32>> {
            Ok(self
                .conn
                .query_row(
                    &format!(
                        "SELECT g.{column} FROM range_results g                          JOIN exercise_results r ON r.id = g.result_id                          JOIN sessions s ON s.id = r.session_id                          WHERE s.user_id = ?1 AND {SUNG} AND g.{column} IS NOT NULL                          ORDER BY r.kind = ?2 DESC, r.created_at DESC, r.id DESC LIMIT 1"
                    ),
                    params![user_id, kind],
                    |r| r.get(0),
                )
                .optional()?)
        };
        let good = self.conn.query_row(
            &format!(
                "SELECT MIN(g.good_low), MAX(g.good_high) FROM range_results g \
             JOIN exercise_results r ON r.id = g.result_id \
             JOIN sessions s ON s.id = r.session_id WHERE s.user_id = ?1 AND {SUNG}"
            ),
            [user_id],
            |r| {
                Ok(Ends {
                    low: r.get(0)?,
                    high: r.get(1)?,
                })
            },
        )?;
        Ok(History {
            good,
            measured,
            last_clean: Ends {
                low: last("clean_low")?,
                high: last("clean_high")?,
            },
        })
    }

    /// The longest steady soft hold this singer has managed, in seconds, from
    /// the results of the exercise `kind`.
    pub fn best_hold(&self, user_id: i64, kind: &str) -> Result<Option<f32>> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT MAX(json_extract(r.metrics, '$.best_hold_secs')) FROM exercise_results r \
             JOIN sessions s ON s.id = r.session_id WHERE s.user_id = ?1 AND {SUNG} AND r.kind = ?2"
            ),
            params![user_id, kind],
            |r| r.get(0),
        )?)
    }

    /// A singer's range day by day, oldest first, from Pitch range and range
    /// training results.
    pub fn range_days(&self, user_id: i64) -> Result<Vec<RangeDay>> {
        let mut st = self.conn.prepare(
            &format!("SELECT substr(r.created_at, 1, 10), r.lowest_hz, r.highest_hz,                     g.good_low, g.good_high              FROM exercise_results r JOIN sessions s ON s.id = r.session_id              LEFT JOIN range_results g ON g.result_id = r.id              WHERE s.user_id = ?1 AND {SUNG} AND (r.kind = 'pitch_range' OR g.result_id IS NOT NULL)              ORDER BY r.created_at, r.id"),
        )?;
        let mut rows = st.query([user_id])?;
        let mut days: Vec<RangeDay> = Vec::new();
        while let Some(row) = rows.next()? {
            let day: String = row.get(0)?;
            let touched = Ends {
                low: midi_of(row.get(1)?),
                high: midi_of(row.get(2)?),
            };
            let good = Ends {
                low: row.get(3)?,
                high: row.get(4)?,
            };
            if touched == Ends::default() && good == Ends::default() {
                continue;
            }
            match days.last_mut().filter(|d| d.day == day) {
                Some(d) => {
                    d.touched.widen(touched);
                    d.good.widen(good);
                }
                None => days.push(RangeDay { day, touched, good }),
            }
        }
        Ok(days)
    }

    // ---- results ---------------------------------------------------------

    /// Record one exercise result in a session.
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

    /// Move a result's timestamp `days_ago` days into the past. Used to seed demo
    /// history and to test streaks; returns `false` if there is no such result.
    pub fn set_result_age(&self, result_id: i64, days_ago: u32) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE exercise_results \
             SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2) WHERE id = ?1",
            params![result_id, format!("-{days_ago} days")],
        )?;
        Ok(n == 1)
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

    /// Every result the singer sang, oldest first, as CSV for a spreadsheet.
    ///
    /// One row per result, after a header: `date` (UTC, as stored), `exercise`,
    /// `completed` (`yes`/`no`), `score` (the result's `overall_score`, if
    /// it has one), `lowest_note`, `highest_note`, `lowest_hz`, `highest_hz`,
    /// `resonance`, and `metrics`, the full stored JSON. Empty fields are left
    /// empty. Like the history view, the demo voice's results are left out.
    /// Fields are quoted as RFC 4180 says, and lines end in CRLF.
    pub fn progress_csv(&self, user_id: i64) -> Result<String> {
        let mut st = self.conn.prepare(&format!(
            "{RESULT_SELECT} JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} ORDER BY r.created_at, r.id"
        ))?;
        let mut out = String::from(
            "date,exercise,completed,score,lowest_note,highest_note,lowest_hz,highest_hz,resonance,metrics\r\n",
        );
        let num = |v: Option<f64>| {
            v.filter(|v| v.is_finite())
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        let note = |hz: Option<f64>| midi_of(hz).map(crate::notes::midi_name).unwrap_or_default();
        for r in st.query_map([user_id], result_from_row)? {
            let r = r?;
            let score = num(r
                .metrics
                .get("overall_score")
                .and_then(serde_json::Value::as_f64));
            let fields = [
                r.created_at,
                r.kind,
                if r.completed { "yes" } else { "no" }.to_owned(),
                score,
                note(r.lowest_hz),
                note(r.highest_hz),
                num(r.lowest_hz),
                num(r.highest_hz),
                num(r.resonance_score),
                r.metrics.to_string(),
            ];
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                csv_field(&mut out, f);
            }
            out.push_str("\r\n");
        }
        Ok(out)
    }

    /// Bests and completion counts for the history view. Demo-voice results, and
    /// sessions with nothing else in them, are left out.
    pub fn user_stats(&self, user_id: i64) -> Result<UserStats> {
        let (sessions, results, lo, hi, res) = self.conn.query_row(
            &format!("SELECT \
               (SELECT count(*) FROM sessions p WHERE p.user_id = ?1 AND ( \
                 NOT EXISTS (SELECT 1 FROM exercise_results r WHERE r.session_id = p.id) \
                 OR EXISTS (SELECT 1 FROM exercise_results r WHERE r.session_id = p.id AND {SUNG}))), \
               count(r.id), min(r.lowest_hz), max(r.highest_hz), max(r.resonance_score) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG}"),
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
        let mut st = self.conn.prepare(&format!(
            "SELECT r.kind, count(*), sum(r.completed), max(r.created_at) \
             FROM exercise_results r JOIN sessions s ON s.id = r.session_id \
             WHERE s.user_id = ?1 AND {SUNG} GROUP BY r.kind ORDER BY r.kind"
        ))?;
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

/// Current and best run of consecutive practice days.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Streaks {
    /// Consecutive days up to today (or yesterday: today isn't over yet).
    pub current: u32,
    /// The longest run ever.
    pub best: u32,
    /// Whether the user has already practised today.
    pub done_today: bool,
}

/// Compute streaks from ascending, de-duplicated day numbers.
pub fn streaks_from_days(days: &[i64], today: i64) -> Streaks {
    let mut best = 0u32;
    let mut run = 0u32;
    let mut prev: Option<i64> = None;
    for &d in days {
        run = if prev == Some(d - 1) { run + 1 } else { 1 };
        best = best.max(run);
        prev = Some(d);
    }
    let done_today = days.last() == Some(&today);
    let alive = matches!(days.last(), Some(&d) if d == today || d == today - 1);
    // `run` is the length of the final run.
    Streaks {
        current: if alive { run } else { 0 },
        best,
        done_today,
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

/// Keeps a query to what the singer really sang. The demo voice's results stay
/// in the history list, but nothing that measures progress may count them: not
/// bests, streaks or today's list, and above all not the singer's range, which
/// picks the notes they are asked to sing.
///
/// Needs the results table as `r`. Results without the flag count as sung.
const SUNG: &str = "json_extract(r.metrics, '$.demo_input') IS NOT 1";

const RESULT_SELECT: &str = "SELECT r.id, r.session_id, r.kind, r.lowest_hz, r.highest_hz, \
     r.resonance_score, r.completed, r.metrics, r.created_at FROM exercise_results r";

fn user_from_row(r: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        name: r.get(1)?,
        voice_type: r.get(2)?,
        notes: r.get(3)?,
        created_at: r.get(4)?,
        noise_floor_db: r.get(5)?,
        gate_db: r.get(6)?,
        calibrated_at: r.get(7)?,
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

/// Appends one CSV field, quoted when it holds a comma, quote or line break.
fn csv_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\r', '\n']) {
        out.push('"');
        out.push_str(&field.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(field);
    }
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

    #[test]
    fn backdated_results_build_streaks_and_weekly_activity() {
        let db = Db::open_in_memory().unwrap();
        let u = db
            .create_user(&UserInput {
                name: "Bo".into(),
                ..Default::default()
            })
            .unwrap();
        let s = db.start_session(u.id).unwrap();
        let add = |days_ago: u32| {
            let r = db
                .record_result(
                    s.id,
                    &NewResult {
                        kind: "humming".into(),
                        completed: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(db.set_result_age(r.id, days_ago).unwrap());
        };
        for d in [0, 1, 2, 4] {
            add(d);
        }
        let st = db.streaks(u.id).unwrap();
        assert_eq!((st.current, st.best, st.done_today), (3, 3, true));
        assert_eq!(db.activity(u.id, 7).unwrap(), [0, 0, 1, 0, 1, 1, 1]);
        assert!(!db.set_result_age(9_999, 1).unwrap());
    }

    #[test]
    fn local_clock_is_sane_and_best_scores_group_by_kind() {
        let db = Db::open_in_memory().unwrap();
        let (h, wd) = db.local_clock().unwrap();
        assert!(h < 24 && wd < 7);
        let u = db
            .create_user(&UserInput {
                name: "Ada".into(),
                ..Default::default()
            })
            .unwrap();
        let s = db.start_session(u.id).unwrap();
        for (kind, score) in [("humming", 40.0), ("humming", 80.0), ("lip_trill", 55.0)] {
            db.record_result(
                s.id,
                &NewResult {
                    kind: kind.into(),
                    completed: true,
                    metrics: serde_json::json!({ "overall_score": score }),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        db.record_result(
            s.id,
            &NewResult {
                kind: "pitch_range".into(),
                completed: true,
                ..Default::default()
            },
        )
        .unwrap();
        let best = db.best_scores(u.id).unwrap();
        assert_eq!(best.get("humming"), Some(&80.0));
        assert_eq!(best.get("lip_trill"), Some(&55.0));
        assert!(
            !best.contains_key("pitch_range"),
            "unscored results are absent"
        );
        assert!(db.best_scores(u.id + 1).unwrap().is_empty());
    }
    use serde_json::json;

    #[test]
    fn the_demo_voice_is_listed_but_never_counts_as_progress() {
        let db = db();
        let ann = alice(&db);
        // The same practice twice: once by the demo voice, once by the singer.
        let practise = |demo: bool, score: f64, lo: f64, hi: f64, notes: (i32, i32)| {
            let s = db.start_session(ann.id).unwrap();
            let result = |kind: &str| NewResult {
                kind: kind.into(),
                lowest_hz: Some(lo),
                highest_hz: Some(hi),
                resonance_score: Some(score),
                completed: true,
                metrics: json!({
                    "overall_score": score, "best_hold_secs": score / 10.0, "demo_input": demo,
                }),
            };
            db.record_result(s.id, &result("humming")).unwrap();
            db.record_result(s.id, &result("pitch_range")).unwrap();
            let ends = Ends {
                low: Some(notes.0),
                high: Some(notes.1),
            };
            db.record_range_result(s.id, &result("range_five_down_ee"), ends, ends)
                .unwrap();
        };

        practise(true, 99.0, 80.0, 900.0, (40, 81));
        assert_eq!(db.streaks(ann.id).unwrap(), Streaks::default());
        assert_eq!(db.activity(ann.id, 2).unwrap(), [0, 0]);
        assert!(db.completed_today(ann.id).unwrap().is_empty());
        assert!(db.best_scores(ann.id).unwrap().is_empty());
        assert!(db.score_history(ann.id, "humming", 9).unwrap().is_empty());
        assert_eq!(db.range_bounds(ann.id).unwrap(), (None, None));
        assert!(db.range_days(ann.id).unwrap().is_empty());
        assert_eq!(db.best_hold(ann.id, "humming").unwrap(), None);
        let history = db.range_history(ann.id, "range_five_down_ee").unwrap();
        assert_eq!(history, History::default());
        assert_eq!(db.user_stats(ann.id).unwrap(), UserStats::default());

        practise(false, 60.0, 130.0, 400.0, (50, 65));
        assert_eq!(db.streaks(ann.id).unwrap().current, 1);
        assert_eq!(db.activity(ann.id, 2).unwrap(), [0, 3]);
        assert_eq!(db.completed_today(ann.id).unwrap().len(), 3);
        assert_eq!(db.best_scores(ann.id).unwrap()["humming"], 60.0);
        assert_eq!(db.score_history(ann.id, "humming", 9).unwrap(), [60.0]);
        assert_eq!(db.range_bounds(ann.id).unwrap(), (Some(130.0), Some(400.0)));
        assert_eq!(db.range_days(ann.id).unwrap()[0].good.low, Some(50));
        assert_eq!(db.best_hold(ann.id, "humming").unwrap(), Some(6.0));
        let history = db.range_history(ann.id, "range_five_down_ee").unwrap();
        assert_eq!((history.good.low, history.good.high), (Some(50), Some(65)));
        assert_eq!(history.last_clean, history.good);
        let stats = db.user_stats(ann.id).unwrap();
        assert_eq!((stats.sessions, stats.results), (1, 3));
        assert_eq!(stats.best_resonance, Some(60.0));
        assert!(stats.by_kind.iter().all(|k| k.attempts == 1));

        // Nothing is hidden or deleted: the list still shows all six.
        assert_eq!(db.recent_results(ann.id, 10).unwrap().len(), 6);
    }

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

    #[test]
    fn streak_math() {
        assert_eq!(streaks_from_days(&[], 100), Streaks::default());
        let s = streaks_from_days(&[98, 99, 100], 100);
        assert_eq!((s.current, s.best, s.done_today), (3, 3, true));
        // Not yet practised today: the streak is still alive until midnight.
        let s = streaks_from_days(&[97, 98, 99], 100);
        assert_eq!((s.current, s.best, s.done_today), (3, 3, false));
        // A missed day breaks it.
        let s = streaks_from_days(&[90, 91, 92, 93, 98], 100);
        assert_eq!((s.current, s.best), (0, 4));
        let s = streaks_from_days(&[90, 91, 92, 93, 99, 100], 100);
        assert_eq!((s.current, s.best), (2, 4));
        let s = streaks_from_days(&[100], 100);
        assert_eq!((s.current, s.best), (1, 1));
    }

    fn result(kind: &str, score: f64, completed: bool) -> NewResult {
        NewResult {
            kind: kind.into(),
            completed,
            metrics: json!({"overall_score": score}),
            ..Default::default()
        }
    }

    #[test]
    fn progress_csv_lists_the_singers_own_sung_results_oldest_first() {
        let db = db();
        let a = alice(&db);
        let other = db
            .create_user(&UserInput {
                name: "Zed".into(),
                ..Default::default()
            })
            .unwrap();
        let s = db.start_session(a.id).unwrap();
        let first = db
            .record_result(s.id, &result("humming", 50.0, true))
            .unwrap();
        db.set_result_age(first.id, 2).unwrap();
        db.record_result(
            s.id,
            &NewResult {
                kind: "sirens".into(),
                lowest_hz: Some(220.0),
                highest_hz: Some(440.0),
                resonance_score: None,
                completed: false,
                metrics: serde_json::json!({"overall_score": 61.5, "note": "a \"quoted\" word"}),
            },
        )
        .unwrap();
        db.record_result(
            s.id,
            &NewResult {
                kind: "demo".into(),
                lowest_hz: None,
                highest_hz: None,
                resonance_score: None,
                completed: true,
                metrics: serde_json::json!({"overall_score": 99.0, "demo_input": true}),
            },
        )
        .unwrap();
        let so = db.start_session(other.id).unwrap();
        db.record_result(so.id, &result("breathing", 11.0, true))
            .unwrap();

        let csv = db.progress_csv(a.id).unwrap();
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert_eq!(
            lines[0],
            "date,exercise,completed,score,lowest_note,highest_note,lowest_hz,highest_hz,resonance,metrics"
        );
        assert_eq!(
            lines.len(),
            4,
            "header, two sung results, final empty: {csv}"
        );
        assert_eq!(lines[3], "");
        assert!(lines[1].split(',').nth(1) == Some("humming"), "{csv}");
        assert!(lines[1].contains(",yes,50,"), "{csv}");
        let sirens = lines[2];
        assert!(
            sirens.contains(",sirens,no,61.5,A3,A4,220,440,,"),
            "{sirens}"
        );
        assert!(
            sirens.ends_with(r#","{""note"":""a \""quoted\"" word"",""overall_score"":61.5}""#),
            "{sirens}"
        );
        assert!(!csv.contains("demo"), "{csv}");
        assert!(!csv.contains("breathing"), "{csv}");

        let empty = db.progress_csv(other.id + 100).unwrap();
        assert_eq!(empty.lines().count(), 1);
    }

    #[test]
    fn progress_queries() {
        let db = db();
        let a = alice(&db);
        let other = db
            .create_user(&UserInput {
                name: "Zed".into(),
                ..Default::default()
            })
            .unwrap();
        let s = db.start_session(a.id).unwrap();
        for (k, sc, done) in [
            ("humming", 50.0, true),
            ("humming", 60.0, true),
            ("humming", 70.0, false),
            ("breathing", 90.0, true),
        ] {
            db.record_result(s.id, &result(k, sc, done)).unwrap();
        }
        let so = db.start_session(other.id).unwrap();
        db.record_result(so.id, &result("humming", 11.0, true))
            .unwrap();

        assert_eq!(
            db.score_history(a.id, "humming", 10).unwrap(),
            vec![50.0, 60.0, 70.0]
        );
        assert_eq!(
            db.score_history(a.id, "humming", 2).unwrap(),
            vec![60.0, 70.0],
            "latest two, oldest first"
        );
        assert!(db.score_history(a.id, "nope", 5).unwrap().is_empty());
        assert_eq!(
            db.score_history(other.id, "humming", 5).unwrap(),
            vec![11.0]
        );

        let mut today = db.completed_today(a.id).unwrap();
        today.sort();
        assert_eq!(today, ["breathing", "humming"]);
        assert!(db.completed_today(9999).unwrap().is_empty());

        let act = db.activity(a.id, 7).unwrap();
        assert_eq!(act.len(), 7);
        assert_eq!(act[6], 3, "three completed results today");
        assert_eq!(act[..6], [0; 6]);

        let st = db.streaks(a.id).unwrap();
        assert_eq!((st.current, st.best, st.done_today), (1, 1, true));
        assert_eq!(db.streaks(9999).unwrap(), Streaks::default());

        assert_eq!(db.range_bounds(a.id).unwrap(), (None, None));
        db.record_result(
            s.id,
            &NewResult {
                kind: "pitch_range".into(),
                lowest_hz: Some(110.0),
                highest_hz: Some(660.0),
                completed: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db.range_bounds(a.id).unwrap(), (Some(110.0), Some(660.0)));
    }

    #[test]
    fn calibration_and_settings_round_trip() {
        let db = db();
        let a = alice(&db);
        assert_eq!(
            (a.noise_floor_db, a.gate_db, a.calibrated_at.clone()),
            (None, None, None)
        );
        assert!(db.set_calibration(a.id, Some((-61.5, -50.0))).unwrap());
        let u = db.get_user(a.id).unwrap().unwrap();
        assert_eq!((u.noise_floor_db, u.gate_db), (Some(-61.5), Some(-50.0)));
        assert!(u.calibrated_at.unwrap().ends_with('Z'));
        // Editing the profile doesn't wipe the calibration.
        db.update_user(
            a.id,
            &UserInput {
                name: "Alice B".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db.get_user(a.id).unwrap().unwrap().gate_db, Some(-50.0));
        assert!(db.set_calibration(a.id, Some((f64::NAN, -50.0))).is_err());
        assert!(db.set_calibration(a.id, None).unwrap());
        assert_eq!(db.get_user(a.id).unwrap().unwrap().gate_db, None);
        assert!(!db.set_calibration(9999, Some((-60.0, -50.0))).unwrap());

        assert_eq!(db.get_setting("input_device").unwrap(), None);
        db.set_setting("input_device", Some("USB Mic")).unwrap();
        db.set_setting("input_device", Some("Built-in")).unwrap();
        assert_eq!(
            db.get_setting("input_device").unwrap().as_deref(),
            Some("Built-in")
        );
        db.set_setting("input_device", None).unwrap();
        assert_eq!(db.get_setting("input_device").unwrap(), None);
    }

    #[test]
    fn v1_database_upgrades_to_v2_keeping_users() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..1]).unwrap();
        conn.execute("INSERT INTO users (name) VALUES ('Legacy')", [])
            .unwrap();
        let db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        let u = db.list_users().unwrap().remove(0);
        assert_eq!((u.name.as_str(), u.gate_db), ("Legacy", None));
        db.set_calibration(u.id, Some((-60.0, -48.0))).unwrap();
        assert_eq!(db.get_setting("x").unwrap(), None);
    }

    fn singer(db: &Db, name: &str) -> (i64, i64) {
        let u = db
            .create_user(&UserInput {
                name: name.into(),
                ..Default::default()
            })
            .unwrap();
        (u.id, db.start_session(u.id).unwrap().id)
    }

    fn hz(midi: i32) -> Option<f64> {
        Some(f64::from(crate::notes::midi_to_hz(midi as f32)))
    }

    fn low(n: i32) -> Ends {
        Ends {
            low: Some(n),
            high: None,
        }
    }

    fn range_row(db: &Db, session: i64, kind: &str, touched: i32, good: i32, clean: i32) {
        let r = NewResult {
            kind: kind.into(),
            lowest_hz: hz(touched),
            ..Default::default()
        };
        db.record_range_result(session, &r, low(good), low(clean))
            .unwrap();
    }

    #[test]
    fn a_v2_database_keeps_its_results_and_gains_range_training() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..2]).unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, name, gate_db) VALUES (1, 'Legacy', -48.0);              INSERT INTO sessions (id, user_id) VALUES (1, 1);              INSERT INTO exercise_results (session_id, kind, lowest_hz, highest_hz, completed, metrics)              VALUES (1, 'pitch_range', 98.0, 392.0, 1, '{\"semitones\":24}');",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        let old = db.recent_results(1, 5).unwrap();
        assert_eq!((old.len(), old[0].highest_hz), (1, Some(392.0)));
        assert_eq!(old[0].metrics["semitones"], 24);
        let history = db.range_history(1, "range_five_down_ee").unwrap();
        assert_eq!(
            (history.measured.low, history.measured.high),
            (Some(43), Some(67))
        );
        assert_eq!(history.last_clean, Ends::default());
        assert_eq!(db.range_days(1).unwrap()[0].touched.low, Some(43));
        range_row(&db, 1, "range_five_down_ee", 41, 42, 42);
        assert_eq!(db.range_days(1).unwrap()[0].good.low, Some(42));
    }

    #[test]
    fn each_singer_resumes_their_own_range_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("vf-range-{}", std::process::id()));
        let path = dir.join("vf.sqlite3");
        let (ann, ben) = {
            let db = Db::open(&path).unwrap();
            let ((ann, a), (ben, b)) = (singer(&db, "Ann"), singer(&db, "Ben"));
            range_row(&db, a, "range_five_down_ee", 50, 52, 51);
            range_row(&db, b, "range_five_down_ee", 38, 40, 39);
            range_row(&db, a, "range_triad_down_foo", 53, 55, 54);
            (ann, ben)
        };
        let db = Db::open(&path).unwrap();
        let clean = |user, kind| db.range_history(user, kind).unwrap().last_clean.low;
        assert_eq!(clean(ann, "range_five_down_ee"), Some(51));
        assert_eq!(clean(ann, "range_triad_down_foo"), Some(54));
        assert_eq!(clean(ben, "range_five_down_ee"), Some(39));
        // An exercise new to a singer borrows their own latest, never another's.
        assert_eq!(clean(ben, "range_sigh_down_hum"), Some(39));
        assert_eq!(db.range_days(ben).unwrap()[0].touched.low, Some(38));
        assert_eq!(db.range_days(ann).unwrap()[0].good.low, Some(52));
        // Deleting a singer takes their range rows with them.
        db.delete_user(ann).unwrap();
        assert!(db.range_days(ann).unwrap().is_empty());
        assert_eq!(clean(ben, "range_five_down_ee"), Some(39));
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
