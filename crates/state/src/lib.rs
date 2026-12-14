use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

pub type Result<T> = std::result::Result<T, rusqlite::Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub headers: Vec<(String, String)>,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub login: String,
    pub requests: u64,
    pub tokens: Tokens,
    pub last_seen: f64,
    pub elapsed_ms: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Call {
    pub tokens: Tokens,
    pub elapsed_ms: u64,
    pub complete: bool,
    pub retry: bool,
    pub keepalive: bool,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct CompactionRecord {
    pub request_id: String,
    pub attempt: u32,
    pub session: String,
    pub context_tokens: Option<u64>,
    pub cold: Option<bool>,
    pub recompact: bool,
    pub outcome: String,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptTrace {
    pub request_id: String,
    pub attempt: u32,
    pub login: String,
    pub http_status: Option<u16>,
}

pub const WINDOW: f64 = 5.0 * 3600.0;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Forecast {
    pub percent: u64,
    pub hit_at: f64,
    pub reset_at: f64,
}

pub fn p90(values: &[i64]) -> Option<i64> {
    let mut v = values.to_vec();
    v.sort_unstable();
    // ceil(0.9*n)-1 without float error: ceil(9n/10)
    (v.len() * 9).div_ceil(10).checked_sub(1).map(|i| v[i])
}

/// None unless the open window's pace would cross the calibrated limit before it resets.
pub fn predict(start: f64, tokens: i64, calibration: &[i64], now: f64) -> Option<Forecast> {
    let limit = p90(calibration)?;
    let elapsed = (now - start) / 60.0;
    let burn = if elapsed > 0.0 {
        tokens as f64 / elapsed
    } else {
        0.0
    };
    if burn <= 0.0 || limit <= 0 || tokens as f64 + burn * (WINDOW / 60.0 - elapsed) <= limit as f64
    {
        return None;
    }
    Some(Forecast {
        percent: (tokens * 100 / limit).max(0) as u64,
        hit_at: now + (limit - tokens) as f64 / burn * 60.0,
        reset_at: start + WINDOW,
    })
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            }
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS rest (
                login TEXT PRIMARY KEY,
                until REAL NOT NULL
            );
            CREATE TABLE IF NOT EXISTS usage (
                login TEXT PRIMARY KEY,
                at REAL NOT NULL
            );
            CREATE TABLE IF NOT EXISTS usage_headers (
                login TEXT NOT NULL,
                idx INTEGER NOT NULL,
                name TEXT NOT NULL,
                value TEXT NOT NULL,
                PRIMARY KEY (login, idx)
            );
            CREATE TABLE IF NOT EXISTS meter_notes (session TEXT, idx INTEGER, digest TEXT, note TEXT, PRIMARY KEY (session, idx, digest));
            CREATE TABLE IF NOT EXISTS calls (
                session TEXT NOT NULL, login TEXT NOT NULL, input INTEGER, output INTEGER,
                cache_read INTEGER, cache_write INTEGER, elapsed_ms INTEGER, complete INTEGER,
                retry INTEGER, keepalive INTEGER, cost_usd REAL
            );
            CREATE TABLE IF NOT EXISTS windows (
                login TEXT NOT NULL, start REAL NOT NULL, tokens INTEGER NOT NULL,
                hit_limit INTEGER NOT NULL, closed INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS calls_session ON calls(session);
            CREATE TABLE IF NOT EXISTS compactions (
                request_id TEXT NOT NULL, attempt INTEGER NOT NULL, session TEXT NOT NULL,
                context_tokens INTEGER, cold INTEGER, recompact INTEGER NOT NULL,
                outcome TEXT NOT NULL, at REAL NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                login TEXT NOT NULL,
                requests INTEGER NOT NULL,
                input INTEGER NOT NULL,
                output INTEGER NOT NULL,
                cache_read INTEGER NOT NULL,
                last_seen REAL NOT NULL
            );",
        )?;
        // Older call rows retain NULL trace fields. Serialize schema upgrades across processes.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let has_trace: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('calls') WHERE name='request_id')",
            [],
            |r| r.get(0),
        )?;
        if !has_trace {
            tx.execute_batch(
                "ALTER TABLE calls ADD COLUMN request_id TEXT;
                ALTER TABLE calls ADD COLUMN attempt INTEGER;
                ALTER TABLE calls ADD COLUMN http_status INTEGER;
                CREATE UNIQUE INDEX calls_attempt ON calls(request_id, attempt);",
            )?;
        }
        tx.commit()?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    pub fn set_rest_until(&self, login: &str, until: f64) -> Result<()> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(
                "INSERT INTO rest (login, until) VALUES (?1, ?2)
             ON CONFLICT(login) DO UPDATE SET until = excluded.until",
                params![login, until],
            )?;
        Ok(())
    }

    pub fn rest_until(&self, login: &str) -> Result<Option<f64>> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT until FROM rest WHERE login = ?1",
                params![login],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn save_usage(&self, login: &str, headers: &[(String, String)], at: f64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM usage_headers WHERE login = ?1", params![login])?;
        for (idx, (name, value)) in headers.iter().enumerate() {
            tx.execute(
                "INSERT INTO usage_headers (login, idx, name, value) VALUES (?1, ?2, ?3, ?4)",
                params![login, idx as i64, name, value],
            )?;
        }
        tx.execute(
            "INSERT INTO usage (login, at) VALUES (?1, ?2)
             ON CONFLICT(login) DO UPDATE SET at = excluded.at",
            params![login, at],
        )?;
        tx.commit()
    }

    pub fn usage(&self, login: &str) -> Result<Option<Usage>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let at: Option<f64> = conn
            .query_row(
                "SELECT at FROM usage WHERE login = ?1",
                params![login],
                |r| r.get(0),
            )
            .optional()?;
        let Some(at) = at else {
            return Ok(None);
        };
        let mut stmt =
            conn.prepare("SELECT name, value FROM usage_headers WHERE login = ?1 ORDER BY idx")?;
        let headers = stmt
            .query_map(params![login], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<(String, String)>>>()?;
        Ok(Some(Usage { headers, at }))
    }

    pub fn record_request(
        &self,
        session: &str,
        login: &str,
        tokens: Tokens,
        now: f64,
    ) -> Result<()> {
        self.record_call(
            session,
            login,
            &Call {
                tokens,
                ..Default::default()
            },
            now,
        )
    }

    /// Add tokens to the login's open 5-hour window, closing it first when it is older than 5 hours.
    pub fn record_window(&self, login: &str, now: f64, tokens: u64, hit_limit: bool) -> Result<()> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        let open = |tx: &rusqlite::Transaction| -> Result<Option<f64>> {
            tx.query_row(
                "SELECT start FROM windows WHERE login=?1 AND closed=0",
                params![login],
                |r| r.get(0),
            )
            .optional()
        };
        if open(&tx)?.is_some_and(|s| now - s > WINDOW) {
            tx.execute(
                "UPDATE windows SET closed=1 WHERE login=?1 AND closed=0",
                params![login],
            )?;
            tx.execute(
                "DELETE FROM windows WHERE login=?1 AND closed=1 AND rowid NOT IN
                 (SELECT rowid FROM windows WHERE login=?1 AND closed=1 ORDER BY start DESC LIMIT 50)",
                params![login],
            )?;
        }
        if open(&tx)?.is_none() {
            tx.execute(
                "INSERT INTO windows VALUES (?1,?2,0,0,0)",
                params![login, now],
            )?;
        }
        tx.execute(
            "UPDATE windows SET tokens=tokens+?2, hit_limit=hit_limit OR ?3 WHERE login=?1 AND closed=0",
            params![login, tokens as i64, hit_limit],
        )?;
        tx.commit()
    }

    /// Same math as almnc: calibrate the limit from closed windows that hit it (else all closed), p90.
    pub fn forecast(&self, login: &str, now: f64) -> Result<Option<Forecast>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let cur: Option<(f64, i64)> = conn
            .query_row(
                "SELECT start, tokens FROM windows WHERE login=?1 AND closed=0",
                params![login],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let mut stmt =
            conn.prepare("SELECT tokens, hit_limit FROM windows WHERE login=?1 AND closed=1")?;
        let closed = stmt
            .query_map(params![login], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
            })?
            .collect::<Result<Vec<_>>>()?;
        Ok(cur.and_then(|(start, tokens)| {
            if now - start > WINDOW {
                return None;
            }
            let hits: Vec<i64> = closed.iter().filter(|w| w.1).map(|w| w.0).collect();
            let all: Vec<i64> = closed.iter().map(|w| w.0).collect();
            predict(
                start,
                tokens,
                if hits.is_empty() { &all } else { &hits },
                now,
            )
        }))
    }

    pub fn note(&self, session: &str, idx: usize, digest: &str) -> Result<Option<String>> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT note FROM meter_notes WHERE session=?1 AND idx=?2 AND digest=?3",
                params![session, idx as i64, digest],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn save_note(&self, session: &str, idx: usize, digest: &str, note: &str) -> Result<()> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(
                "INSERT OR REPLACE INTO meter_notes VALUES (?1,?2,?3,?4)",
                params![session, idx as i64, digest, note],
            )
            .map(|_| ())
    }

    pub fn latest(&self, session: &str, feedback: bool) -> Result<Option<Call>> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).query_row("SELECT input,output,cache_read,cache_write,elapsed_ms,complete,retry,keepalive,cost_usd FROM calls WHERE session=?1 AND (?2=0 OR (complete AND NOT keepalive)) ORDER BY rowid DESC LIMIT 1",
            params![session,feedback], |r| Ok(Call {
                tokens: Tokens {input:r.get(0)?,output:r.get(1)?,cache_read:r.get(2)?,cache_write:r.get(3)?},
                elapsed_ms:r.get(4)?,complete:r.get(5)?,retry:r.get(6)?,keepalive:r.get(7)?,cost_usd:r.get(8)?
            })).optional()
    }

    pub fn record_compaction(&self, record: &CompactionRecord) -> Result<()> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).execute(
            "INSERT INTO compactions (request_id,attempt,session,context_tokens,cold,recompact,outcome,at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                record.request_id,
                record.attempt,
                record.session,
                record.context_tokens.map(|t| t as i64),
                record.cold,
                record.recompact,
                record.outcome,
                record.at
            ],
        )?;
        Ok(())
    }

    pub fn recent_compactions(&self, limit: u32) -> Result<Vec<CompactionRecord>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT request_id,attempt,session,context_tokens,cold,recompact,outcome,at
             FROM compactions ORDER BY rowid DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            Ok(CompactionRecord {
                request_id: r.get(0)?,
                attempt: r.get(1)?,
                session: r.get(2)?,
                context_tokens: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                cold: r.get(4)?,
                recompact: r.get(5)?,
                outcome: r.get(6)?,
                at: r.get(7)?,
            })
        })?;
        rows.collect()
    }

    pub fn record_call(&self, session: &str, login: &str, call: &Call, now: f64) -> Result<()> {
        self.record_attempt(session, login, call, now, None)
    }

    pub fn recent_attempts(&self, session: &str) -> Result<Vec<AttemptTrace>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "WITH recent AS (
                SELECT request_id, MAX(rowid) AS newest FROM calls
                WHERE session=?1 AND request_id IS NOT NULL
                GROUP BY request_id ORDER BY newest DESC LIMIT 5
             )
             SELECT c.request_id, c.attempt, c.login, c.http_status
             FROM recent JOIN calls c ON c.request_id=recent.request_id
             ORDER BY recent.newest DESC, c.attempt",
        )?;
        let rows = stmt.query_map([session], |r| {
            Ok(AttemptTrace {
                request_id: r.get(0)?,
                attempt: r.get(1)?,
                login: r.get(2)?,
                http_status: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn record_attempt(
        &self,
        session: &str,
        login: &str,
        call: &Call,
        now: f64,
        trace: Option<(&str, u32, Option<u16>)>,
    ) -> Result<()> {
        let (request_id, attempt, http_status) = trace
            .map(|(id, n, status)| (Some(id), Some(n), status))
            .unwrap_or_default();
        let tokens = call.tokens;
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO calls (session,login,input,output,cache_read,cache_write,elapsed_ms,complete,
                retry,keepalive,cost_usd,request_id,attempt,http_status)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                session,
                login,
                tokens.input,
                tokens.output,
                tokens.cache_read,
                tokens.cache_write,
                call.elapsed_ms,
                call.complete,
                call.retry,
                call.keepalive,
                call.cost_usd,request_id,attempt,http_status
            ],
        )?;
        if session.is_empty() {
            return tx.commit();
        }
        tx.execute(
            "INSERT INTO sessions (id, login, requests, input, output, cache_read, last_seen)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                login = excluded.login,
                requests = requests + 1,
                input = input + excluded.input,
                output = output + excluded.output,
                cache_read = cache_read + excluded.cache_read,
                last_seen = excluded.last_seen",
            params![
                session,
                login,
                tokens.input as i64,
                tokens.output as i64,
                tokens.cache_read as i64,
                now
            ],
        )?;
        tx.commit()
    }

    pub fn session(&self, id: &str) -> Result<Option<SessionRow>> {
        self.conn
            .lock().unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT id, login, requests, input, output, cache_read, last_seen, (SELECT COALESCE(SUM(cache_write),0) FROM calls WHERE session=sessions.id),
                (SELECT COALESCE(SUM(elapsed_ms),0) FROM calls WHERE session=sessions.id),
                (SELECT CASE WHEN COUNT(cost_usd)=sessions.requests THEN SUM(cost_usd) END FROM calls WHERE session=sessions.id)
                 FROM sessions WHERE id = ?1",
                params![id],
                session_row,
            )
            .optional()
    }

    pub fn session_cwd(&self, id: &str) -> Option<String> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT json_extract(policy,'$.cwd') FROM startup_sessions WHERE session=?1",
                [id],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    pub fn session_identity(&self, id: &str) -> Option<String> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT identity FROM session_identities WHERE session=?1",
                [id],
                |r| r.get(0),
            )
            .ok()
    }

    /// Active delegated panes as (profile, root session, count): each pane counts under the top of its parent chain.
    pub fn active_panes(&self) -> Vec<(String, String, u64)> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut stmt) = conn.prepare(
            "SELECT profile, parent FROM pane_tasks WHERE state IN ('starting','opening','opened')",
        ) else {
            return vec![];
        };
        let tasks: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        let mut counts: Vec<(String, String, u64)> = vec![];
        for (profile, parent) in tasks {
            let mut root = parent;
            let mut seen = vec![root.clone()];
            while let Some(up) = conn
                .query_row(
                    "SELECT json_extract(identity,'$.parent') FROM session_identities WHERE session=?1",
                    [&root],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
                .filter(|up| !seen.contains(up))
            {
                seen.push(up.clone());
                root = up;
            }
            match counts.iter_mut().find(|c| c.0 == profile && c.1 == root) {
                Some(c) => c.2 += 1,
                None => counts.push((profile, root, 1)),
            }
        }
        counts
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, login, requests, input, output, cache_read, last_seen, (SELECT COALESCE(SUM(cache_write),0) FROM calls WHERE session=sessions.id),
                (SELECT COALESCE(SUM(elapsed_ms),0) FROM calls WHERE session=sessions.id),
                (SELECT CASE WHEN COUNT(cost_usd)=sessions.requests THEN SUM(cost_usd) END FROM calls WHERE session=sessions.id)
             FROM sessions ORDER BY last_seen DESC",
        )?;
        let rows = stmt
            .query_map([], session_row)?
            .collect::<Result<Vec<SessionRow>>>()?;
        Ok(rows)
    }
}

fn session_row(r: &rusqlite::Row) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: r.get(0)?,
        login: r.get(1)?,
        requests: r.get::<_, i64>(2)? as u64,
        tokens: Tokens {
            input: r.get::<_, i64>(3)? as u64,
            output: r.get::<_, i64>(4)? as u64,
            cache_read: r.get::<_, i64>(5)? as u64,
            cache_write: r.get(7)?,
        },
        last_seen: r.get(6)?,
        elapsed_ms: r.get(8)?,
        cost_usd: r.get(9)?,
    })
}
