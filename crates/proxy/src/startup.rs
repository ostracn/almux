use axum::http::HeaderMap;
use bytes::Bytes;
use serde_json::{json, Value};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

fn python() -> std::ffi::OsString {
    std::env::var_os("ALMUX_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into())
}

impl Worker {
    fn start(home: &Path) -> io::Result<Self> {
        let plugin = std::env::var_os("ALMUX_MAILBOX_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/almux")
            });
        let mut child = Command::new(python())
            .args(["-B", "-m", "startup.worker"])
            .arg(home.canonicalize()?)
            .current_dir(plugin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            input: child.stdin.take().expect("piped stdin"),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            _child: child,
        })
    }

    async fn exchange(&mut self, packet: &[u8]) -> io::Result<Option<Bytes>> {
        self.input.write_all(packet).await?;
        self.input.write_all(b"\n").await?;
        self.input.flush().await?;
        let mut line = Vec::new();
        self.output.read_until(b'\n', &mut line).await?;
        let reply: Value = serde_json::from_slice(&line)?;
        match reply.get("body") {
            Some(Value::Null) => Ok(None),
            Some(value) if value.is_object() => Ok(Some(Bytes::from(serde_json::to_vec(value)?))),
            _ => Err(io::Error::other("invalid startup worker response")),
        }
    }
}

#[derive(Default)]
pub(crate) struct Startup(Mutex<Option<Worker>>);

impl Startup {
    pub async fn apply(&self, home: &Path, headers: &HeaderMap, body: Bytes) -> io::Result<Bytes> {
        let Some(token) = headers.get("x-almux-startup") else {
            return Ok(body);
        };
        let token = token.to_str().map_err(io::Error::other)?;
        let input: Value = serde_json::from_slice(&body)?;
        let mut metadata = serde_json::Map::new();
        for name in [
            "x-claude-code-agent-id",
            "x-claude-code-parent-agent-id",
            "x-claude-code-request-class",
            "x-claude-code-agent-type",
        ] {
            if let Some(value) = headers.get(name).and_then(|h| h.to_str().ok()) {
                metadata.insert(name.into(), value.into());
            }
        }
        let packet = serde_json::to_vec(&json!({"token":token,"headers":metadata,"body":input}))?;
        let mut slot = self.0.lock().await;
        // Own the process during I/O so cancellation cannot leave a stale reply in the pipe.
        let mut worker = match slot.take() {
            Some(worker) => worker,
            None => Worker::start(home)?,
        };
        let result =
            tokio::time::timeout(Duration::from_secs(20), worker.exchange(&packet)).await??;
        *slot = Some(worker);
        Ok(result.unwrap_or(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_defaults_to_the_name_the_platform_installs() {
        std::env::remove_var("ALMUX_PYTHON");
        assert_eq!(python(), if cfg!(windows) { "python" } else { "python3" });
    }
    #[tokio::test]
    async fn pinned_worker_rewrites_first_and_later_requests_and_replays_identically() {
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("ALMUX_ALMNC", home.path().join("no-almnc")); // never the installed almnc
        let setup = Command::new(python())
            .args([
                "-c",
                r#"import sys,sqlite3
db=sqlite3.connect(sys.argv[1])
db.execute('CREATE TABLE startup_sessions(profile, role, session, token, policy)')
db.execute("INSERT INTO startup_sessions VALUES('work','lead','session','test','{}')")
db.commit()"#,
            ])
            .arg(pool::config::db_path(home.path()))
            .status()
            .await
            .unwrap();
        assert!(setup.success());
        let plugin = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(plugin.path().join("startup")).unwrap();
        std::fs::write(
            plugin.path().join("startup/worker.py"),
            "import json, sys\nfor line in sys.stdin:\n    req = json.loads(line)\n    print(json.dumps({'body': req['body']}), flush=True)\n",
        )
        .unwrap();
        std::env::set_var("ALMUX_MAILBOX_DIR", plugin.path());
        let worker = Startup::default();
        let mut headers = HeaderMap::new();
        headers.insert("x-almux-startup", "test".parse().unwrap());
        let mut request = json!({"tools":[{"name":"ToolSearch"},{"name":"Artifact"}],
            "messages":[{"role":"user","content":"start"}]});
        let encode = |v: &Value| Bytes::from(v.to_string());
        let first = worker
            .apply(home.path(), &headers, encode(&request))
            .await
            .unwrap();
        let decoded: Value = serde_json::from_slice(&first).unwrap();
        request["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":"done"}),
            json!({"role":"user","content":"again"}),
        ]);
        let second = worker
            .apply(home.path(), &headers, encode(&request))
            .await
            .unwrap();
        let retry = worker
            .apply(home.path(), &headers, encode(&request))
            .await
            .unwrap();
        assert_eq!(second, retry);
        let follow: Value = serde_json::from_slice(&second).unwrap();
        assert_eq!(decoded["messages"][0], follow["messages"][0]);
        assert_eq!(follow["tools"], decoded["tools"]);
        assert_eq!(
            worker
                .apply(home.path(), &HeaderMap::new(), encode(&request))
                .await
                .unwrap(),
            encode(&request)
        );
    }
}
