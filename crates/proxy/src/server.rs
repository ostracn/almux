use pool::config::Config;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Options {
    pub home: PathBuf,
    pub config: Config,
    pub upstream: String,
    pub port: u16,
    pub runner: Arc<dyn creds::Runner>,
}

pub struct Running {
    pub addr: SocketAddr,
    pub key: String,
    pub handle: tokio::task::JoinHandle<()>,
}

pub async fn start(_options: Options) -> std::io::Result<Running> {
    todo!("bind 127.0.0.1:port, write <home>/serve.json {{port,key}}, serve /v1/* and /api/status")
}
