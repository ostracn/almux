use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use almux_mux::osc::{OscEvent, OscParser};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

#[derive(Debug, Clone)]
pub struct PtyConfig {
    pub program: Option<String>,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
    pub env: BTreeMap<String, String>,
}

impl Default for PtyConfig {
    fn default() -> Self {
        Self {
            program: None,
            args: Vec::new(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            cols: 100,
            rows: 30,
            env: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSnapshot {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<String>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub alive: bool,
}

pub struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    parser: Arc<Mutex<vt100::Parser>>,
    events: Arc<Mutex<Vec<OscEvent>>>,
    alive: Arc<AtomicBool>,
}

impl PtySession {
    pub fn spawn(config: PtyConfig) -> Result<Self, String> {
        let nz_rows =
            NonZeroU16::new(config.rows).ok_or_else(|| "pty rows must be >= 1".to_string())?;
        let nz_cols =
            NonZeroU16::new(config.cols).ok_or_else(|| "pty cols must be >= 1".to_string())?;
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: config.rows,
                cols: config.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("open pty: {e}"))?;

        let program = config.program.unwrap_or_else(default_shell);
        let mut cmd = CommandBuilder::new(&program);
        for arg in &config.args {
            cmd.arg(arg);
        }
        cmd.cwd(&config.cwd);
        for (k, v) in &config.env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("spawn pty command '{program}': {e}"))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("clone pty reader: {e}"))?;
        let writer = Arc::new(Mutex::new(
            pair.master
                .take_writer()
                .map_err(|e| format!("take pty writer: {e}"))?,
        ));

        let parser = Arc::new(Mutex::new(vt100::Parser::new(nz_rows, nz_cols, 2000)));
        let events = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let parser_bg = Arc::clone(&parser);
        let events_bg = Arc::clone(&events);
        let alive_bg = Arc::clone(&alive);
        let writer_bg = Arc::clone(&writer);

        std::thread::spawn(move || {
            let mut osc = OscParser::new();
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        alive_bg.store(false, Ordering::SeqCst);
                        break;
                    }
                    Ok(n) => {
                        let chunk = &buf[..n];
                        let parsed = osc.feed(chunk);
                        if !parsed.is_empty() {
                            let mut q = events_bg.lock().unwrap_or_else(|e| e.into_inner());
                            q.extend(parsed);
                        }
                        let (row, col) = {
                            let mut vt = parser_bg.lock().unwrap_or_else(|e| e.into_inner());
                            vt.process(chunk);
                            vt.screen().cursor_position()
                        };
                        // Answer CSI 6 n (Device Status Report) so Windows ConPTY & shells don't stall.
                        if chunk.windows(4).any(|w| w == b"\x1b[6n") {
                            let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                            let mut w = writer_bg.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = w.write_all(reply.as_bytes());
                            let _ = w.flush();
                        }
                    }
                }
            }
        });

        Ok(Self {
            master: Mutex::new(pair.master),
            writer,
            child: Mutex::new(child),
            parser,
            events,
            alive,
        })
    }

    pub fn write_input(&self, bytes: &[u8]) -> Result<(), String> {
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        w.write_all(bytes).map_err(|e| format!("write pty: {e}"))?;
        w.flush().map_err(|e| format!("flush pty: {e}"))?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let nz_rows = NonZeroU16::new(rows).ok_or_else(|| "pty rows must be >= 1".to_string())?;
        let nz_cols = NonZeroU16::new(cols).ok_or_else(|| "pty cols must be >= 1".to_string())?;
        let master = self.master.lock().unwrap_or_else(|e| e.into_inner());
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("resize pty: {e}"))?;
        let mut vt = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        vt.screen_mut().set_size(nz_rows, nz_cols);
        Ok(())
    }

    pub fn snapshot(&self) -> ScreenSnapshot {
        let vt = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let screen = vt.screen();
        let (nz_rows, nz_cols) = screen.size();
        let rows = nz_rows.get();
        let cols = nz_cols.get();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let lines: Vec<String> = screen.rows(0, cols).collect();
        ScreenSnapshot {
            cols,
            rows,
            lines,
            cursor_row,
            cursor_col,
            alive: self.alive.load(Ordering::SeqCst),
        }
    }

    pub fn drain_events(&self) -> Vec<OscEvent> {
        let mut q = self.events.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *q)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
    }
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".to_string())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
    }
}
