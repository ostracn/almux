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
        let conn = Connection::open(path)?;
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
            CREATE INDEX IF NOT EXISTS calls_session ON calls(session);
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
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    pub fn set_rest_until(&self, login: &str, until: f64) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO rest (login, until) VALUES (?1, ?2)
             ON CONFLICT(login) DO UPDATE SET until = excluded.until",
            params![login, until],
        )?;
        Ok(())
    }

    pub fn rest_until(&self, login: &str) -> Result<Option<f64>> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT until FROM rest WHERE login = ?1",
                params![login],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn save_usage(&self, login: &str, headers: &[(String, String)], at: f64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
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
        let conn = self.conn.lock().unwrap();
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

    pub fn note(&self, session: &str, idx: usize, digest: &str) -> Result<Option<String>> {
        self.conn
            .lock()
            .unwrap()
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
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO meter_notes VALUES (?1,?2,?3,?4)",
                params![session, idx as i64, digest, note],
            )
            .map(|_| ())
    }

    pub fn latest(&self, session: &str, feedback: bool) -> Result<Option<Call>> {
        self.conn.lock().unwrap().query_row("SELECT input,output,cache_read,cache_write,elapsed_ms,complete,retry,keepalive,cost_usd FROM calls WHERE session=?1 AND (?2=0 OR (complete AND NOT keepalive)) ORDER BY rowid DESC LIMIT 1",
            params![session,feedback], |r| Ok(Call {
                tokens: Tokens {input:r.get(0)?,output:r.get(1)?,cache_read:r.get(2)?,cache_write:r.get(3)?},
                elapsed_ms:r.get(4)?,complete:r.get(5)?,retry:r.get(6)?,keepalive:r.get(7)?,cost_usd:r.get(8)?
            })).optional()
    }

    pub fn record_call(&self, session: &str, login: &str, call: &Call, now: f64) -> Result<()> {
        let tokens = call.tokens;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO calls VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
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
                call.cost_usd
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
            .lock()
            .unwrap()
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

    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        let conn = self.conn.lock().unwrap();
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
