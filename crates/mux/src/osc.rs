#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscEvent {
    Notification { title: Option<String>, body: String },
    Title(String),
}

enum State {
    Normal,
    Esc,
    Osc,
    OscEsc,
}

/// Streaming OSC 9 / 99 / 777 / 0 / 2 terminal escape parser.
/// Safe across arbitrary PTY read chunk boundaries.
pub struct OscParser {
    state: State,
    buf: Vec<u8>,
}

const MAX_OSC_LEN: usize = 8192;

impl Default for OscParser {
    fn default() -> Self {
        Self::new()
    }
}

impl OscParser {
    pub fn new() -> Self {
        Self {
            state: State::Normal,
            buf: Vec::new(),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<OscEvent> {
        let mut events = Vec::new();
        for &b in bytes {
            match self.state {
                State::Normal => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    }
                }
                State::Esc => {
                    if b == b']' {
                        self.buf.clear();
                        self.state = State::Osc;
                    } else if b == 0x1b {
                        self.state = State::Esc;
                    } else {
                        self.state = State::Normal;
                    }
                }
                State::Osc => {
                    if b == 0x07 {
                        if let Some(ev) = parse_osc_payload(&self.buf) {
                            events.push(ev);
                        }
                        self.buf.clear();
                        self.state = State::Normal;
                    } else if b == 0x1b {
                        self.state = State::OscEsc;
                    } else if self.buf.len() < MAX_OSC_LEN {
                        self.buf.push(b);
                    } else {
                        self.buf.clear();
                        self.state = State::Normal;
                    }
                }
                State::OscEsc => {
                    if b == b'\\' {
                        if let Some(ev) = parse_osc_payload(&self.buf) {
                            events.push(ev);
                        }
                        self.buf.clear();
                        self.state = State::Normal;
                    } else if b == b']' {
                        self.buf.clear();
                        self.state = State::Osc;
                    } else if b == 0x1b {
                        self.buf.clear();
                        self.state = State::Esc;
                    } else {
                        self.buf.clear();
                        self.state = State::Normal;
                    }
                }
            }
        }
        events
    }
}

fn parse_osc_payload(raw: &[u8]) -> Option<OscEvent> {
    let text = std::str::from_utf8(raw).ok()?;
    let (code, rest) = text.split_once(';')?;
    match code {
        "0" | "2" => {
            let title = rest.trim();
            if title.is_empty() {
                None
            } else {
                Some(OscEvent::Title(title.to_string()))
            }
        }
        "9" => {
            let body = rest.trim();
            if body.is_empty() {
                None
            } else {
                Some(OscEvent::Notification {
                    title: None,
                    body: body.to_string(),
                })
            }
        }
        "99" => {
            let (_, body) = rest.split_once(';')?;
            let body = body.trim();
            if body.is_empty() {
                None
            } else {
                Some(OscEvent::Notification {
                    title: None,
                    body: body.to_string(),
                })
            }
        }
        "777" => {
            let mut parts = rest.splitn(3, ';');
            let kind = parts.next()?;
            if kind != "notify" {
                return None;
            }
            let title = parts.next()?.trim();
            let body = parts.next()?.trim();
            if body.is_empty() {
                return None;
            }
            Some(OscEvent::Notification {
                title: (!title.is_empty()).then(|| title.to_string()),
                body: body.to_string(),
            })
        }
        _ => None,
    }
}
