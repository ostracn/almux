use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_UPSTREAM: &str = "https://api.anthropic.com";

/// Holds either a reused external proxy port or an embedded proxy instance
/// that stays alive for the lifetime of the GUI session.
pub struct ProxyHandle {
    port: Option<u16>,
    running: Option<proxy::Running>,
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.handle.abort();
        }
    }
}

impl ProxyHandle {
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

fn is_port_reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

/// Reuse an already-running local proxy if reachable, otherwise start an
/// embedded proxy from `$LOCUS_HOME/config.toml` when present and valid.
pub fn resolve_or_start_proxy(
    home: &Path,
    existing_port: Option<u16>,
    runtime: &tokio::runtime::Runtime,
) -> ProxyHandle {
    if let Some(port) = existing_port {
        if is_port_reachable(port) {
            return ProxyHandle {
                port: Some(port),
                running: None,
            };
        }
    }

    let config_path = home.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&config_path) else {
        return ProxyHandle {
            port: None,
            running: None,
        };
    };
    let Ok(config) = pool::config::parse(&text) else {
        return ProxyHandle {
            port: None,
            running: None,
        };
    };

    let upstream = std::env::var("ALMUX_UPSTREAM").unwrap_or_else(|_| DEFAULT_UPSTREAM.to_string());
    let home_buf = home.to_path_buf();
    let started = runtime.block_on(proxy::start(proxy::Options {
        home: home_buf,
        config,
        upstream,
        port: 0,
        runner: Arc::new(creds::SystemRunner::default()),
    }));

    match started {
        Ok(running) => {
            let port = running.addr.port();
            ProxyHandle {
                port: Some(port),
                running: Some(running),
            }
        }
        Err(_) => ProxyHandle {
            port: None,
            running: None,
        },
    }
}
