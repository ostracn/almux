use axum::http::HeaderMap;
use bytes::Bytes;
use serde_json::{json, Value};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

const HELLO_WAIT: Duration = Duration::from_secs(20);
const REWRITE_WAIT: Duration = Duration::from_secs(30);
const OBSERVE_WAIT: Duration = Duration::from_secs(10);
const RESTART_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Hints {
    pub context_tokens: Option<u64>,
    pub cold: Option<bool>,
    pub recompact: bool,
}

pub(crate) enum Outcome {
    Body(Bytes),
    Reply(u16, Bytes),
}

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Worker {
    async fn start() -> io::Result<Self> {
        let mut child =
            Command::new(std::env::var_os("ALMUX_ALMNC").unwrap_or_else(|| "almnc".into()))
                .arg("worker")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
        let mut worker = Self {
            input: child.stdin.take().expect("piped stdin"),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            _child: child,
            next: 0,
        };
        let hello =
            json!({"call": "hello", "host_version": concat!("almux ", env!("CARGO_PKG_VERSION"))});
        let hello = tokio::time::timeout(HELLO_WAIT, worker.call(hello))
            .await
            .map_err(|_| io::Error::other("almnc worker did not answer hello"))??;
        let capabilities = hello["capabilities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for need in ["rewrite", "observe", "hints"] {
            if !capabilities.iter().any(|c| c == need) {
                return Err(io::Error::other(format!(
                    "almnc worker lacks '{need}'; update almnc"
                )));
            }
        }
        Ok(worker)
    }

    async fn call(&mut self, mut msg: Value) -> io::Result<Value> {
        self.next += 1;
        msg["id"] = self.next.into();
        let mut line = serde_json::to_vec(&msg)?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await?;
        let mut reply = Vec::new();
        if self.output.read_until(b'\n', &mut reply).await? == 0 {
            return Err(io::Error::other("almnc worker exited"));
        }
        let reply: Value = serde_json::from_slice(&reply)?;
        if reply["id"] != self.next {
            return Err(io::Error::other("almnc worker answered out of order"));
        }
        Ok(reply)
    }
}

#[derive(Default)]
pub(crate) struct Compaction {
    worker: Mutex<Option<Worker>>,
    degraded: std::sync::Mutex<Option<String>>,
    failed_start: std::sync::Mutex<Option<std::time::Instant>>,
    lost: std::sync::Mutex<(u64, Option<String>)>,
}

impl Compaction {
    async fn start(&self) -> io::Result<Worker> {
        if let Some(at) = *self.failed_start.lock().unwrap_or_else(|e| e.into_inner()) {
            if at.elapsed() < RESTART_AFTER {
                return Err(io::Error::other("almnc worker unavailable"));
            }
        }
        let started = Worker::start().await;
        *self.failed_start.lock().unwrap_or_else(|e| e.into_inner()) =
            started.is_err().then(std::time::Instant::now);
        started
    }

    async fn call(&self, msg: Value, wait: Duration) -> io::Result<Value> {
        let mut slot = self.worker.lock().await;
        let (mut worker, fresh) = match slot.take() {
            Some(worker) => (worker, false),
            None => (self.start().await?, true),
        };
        let reply = match tokio::time::timeout(wait, worker.call(msg.clone())).await {
            Err(_) => return Err(io::Error::other("almnc worker timed out")),
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) if fresh => return Err(error),
            Ok(Err(error)) => {
                drop(worker);
                {
                    let mut lost = self.lost.lock().unwrap_or_else(|e| e.into_inner());
                    lost.0 += 1;
                    lost.1 = Some(error.to_string());
                }
                eprintln!("almux compaction: almnc worker lost ({error}), restarting");
                worker = self.start().await?;
                tokio::time::timeout(wait, worker.call(msg))
                    .await
                    .map_err(|_| io::Error::other("almnc worker timed out"))??
            }
        };
        *slot = Some(worker);
        if reply["ok"] != true {
            return Err(io::Error::other(
                reply["error"]
                    .as_str()
                    .unwrap_or("almnc worker failed")
                    .to_string(),
            ));
        }
        Ok(reply)
    }

    fn note<T>(&self, result: &io::Result<T>) {
        let mut degraded = self.degraded.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(_) => *degraded = None,
            Err(error) => {
                eprintln!("almux compaction: degraded, forwarding unchanged: {error}");
                *degraded = Some(error.to_string());
            }
        }
    }

    pub fn degraded(&self) -> Option<String> {
        self.degraded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn worker_lost(&self) -> (u64, Option<String>) {
        self.lost.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub async fn rewrite(
        &self,
        request_id: &str,
        headers: &HeaderMap,
        body: &Bytes,
        login: &str,
        hints: Hints,
        identity: Option<Value>,
    ) -> Result<Outcome, String> {
        let result = self
            .ask(request_id, headers, body, login, hints, identity)
            .await;
        self.note(&result);
        result.map_err(|e| e.to_string())
    }

    async fn ask(
        &self,
        request_id: &str,
        headers: &HeaderMap,
        body: &Bytes,
        login: &str,
        hints: Hints,
        identity: Option<Value>,
    ) -> io::Result<Outcome> {
        let text = std::str::from_utf8(body).map_err(io::Error::other)?;
        let marks: serde_json::Map<String, Value> = headers
            .iter()
            .filter(|(k, _)| k.as_str().starts_with("x-claude-code-"))
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.into())))
            .collect();
        let mut msg = json!({"call": "rewrite", "request_id": request_id, "kind": "messages",
            "layers": "compaction", "headers": marks, "body": text, "login": login,
            "recompact": hints.recompact});
        if let Some(tokens) = hints.context_tokens {
            msg["context_tokens"] = tokens.into();
        }
        if let Some(cold) = hints.cold {
            msg["cold"] = cold.into();
        }
        if let Some(identity) = identity {
            msg["identity"] = identity;
        }
        let reply = self.call(msg, REWRITE_WAIT).await?;
        if let Some(refusal) = reply.get("reply").filter(|r| r.is_object()) {
            let status = refusal["status"]
                .as_u64()
                .and_then(|s| u16::try_from(s).ok())
                .ok_or_else(|| io::Error::other("almnc reply has no status"))?;
            let text = refusal["body"].as_str().unwrap_or_default();
            return Ok(Outcome::Reply(status, Bytes::from(text.to_string())));
        }
        match reply["body"].as_str() {
            Some(sent) if sent == text => Ok(Outcome::Body(body.clone())),
            Some(sent) => Ok(Outcome::Body(Bytes::from(sent.to_string()))),
            None => Err(io::Error::other("almnc reply has no body")),
        }
    }

    pub async fn observe(&self, request_id: &str, status: u16, login: &str, reply: &[u8]) {
        let msg = json!({"call": "observe", "request_id": request_id, "status": status,
            "login": login, "reply_body": String::from_utf8_lossy(reply)});
        let result = self.call(msg, OBSERVE_WAIT).await;
        self.note(&result);
    }
}
