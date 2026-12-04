use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

pub type Result<T> = std::result::Result<T, rusqlite::Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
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
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
                })?;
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
        tx.execute(
            "DELETE FROM usage_headers WHERE login = ?1",
            params![login],
        )?;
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
        let mut stmt = conn.prepare(
            "SELECT name, value FROM usage_headers WHERE login = ?1 ORDER BY idx",
        )?;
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
        self.conn.lock().unwrap().execute(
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
        Ok(())
    }

    pub fn session(&self, id: &str) -> Result<Option<SessionRow>> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT id, login, requests, input, output, cache_read, last_seen
                 FROM sessions WHERE id = ?1",
                params![id],
                session_row,
            )
            .optional()
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, login, requests, input, output, cache_read, last_seen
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
        },
        last_seen: r.get(6)?,
    })
}
