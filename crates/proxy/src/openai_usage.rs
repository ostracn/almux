//! Token usage from OpenAI-style replies: Responses API and Chat Completions, JSON or SSE.
//! Mapped onto `state::Tokens`: cache_read = cached_tokens, input = total input - cached,
//! output = output, cache_write = 0.
use brotli::DecompressorWriter;
use flate2::write::{GzDecoder, ZlibDecoder};
use serde_json::Value;
use state::Tokens;
use std::io::Write;

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Usage object (either API's field names) -> Tokens.
pub fn tokens_from_usage(usage: &Value) -> Option<Tokens> {
    let n = |v: &Value| v.as_u64();
    let (total, out, cached) = if n(&usage["input_tokens"]).is_some() {
        (
            n(&usage["input_tokens"]),
            n(&usage["output_tokens"]),
            n(&usage["input_tokens_details"]["cached_tokens"]),
        )
    } else {
        (
            n(&usage["prompt_tokens"]),
            n(&usage["completion_tokens"]),
            n(&usage["prompt_tokens_details"]["cached_tokens"]),
        )
    };
    let total = total?;
    let cached = cached.unwrap_or(0).min(total);
    Some(Tokens {
        input: total - cached,
        output: out.unwrap_or(0),
        cache_read: cached,
        cache_write: 0,
    })
}

/// Usage in one JSON value: a Responses `response.completed` event, a Chat Completions
/// chunk, or a whole non-streaming body.
fn tokens_from_value(v: &Value) -> Option<Tokens> {
    let usage = if v["type"] == "response.completed" || v["type"] == "response.done" {
        &v["response"]["usage"]
    } else if v["usage"].is_object() {
        &v["usage"]
    } else {
        &v["response"]["usage"]
    };
    tokens_from_usage(usage)
}

#[derive(Default)]
struct Sink {
    line: Vec<u8>,
    overflowed: bool,
    raw: Vec<u8>,
    found: Option<Tokens>,
}

impl Sink {
    fn feed(&mut self, bytes: &[u8]) {
        if self.raw.len() < MAX_BODY_BYTES {
            let room = MAX_BODY_BYTES - self.raw.len();
            self.raw.extend_from_slice(&bytes[..bytes.len().min(room)]);
        }
        for &b in bytes {
            if b == b'\n' {
                if !self.overflowed {
                    self.sse_line();
                }
                self.line.clear();
                self.overflowed = false;
            } else if self.line.len() < MAX_LINE_BYTES {
                self.line.push(b);
            } else {
                self.overflowed = true;
            }
        }
    }

    fn sse_line(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        let Some(data) = text.trim_end_matches('\r').strip_prefix("data:") else {
            return;
        };
        if let Some(t) = serde_json::from_str::<Value>(data.trim())
            .ok()
            .and_then(|v| tokens_from_value(&v))
        {
            self.found = Some(t);
        }
    }

    fn finish(mut self) -> Option<Tokens> {
        if !self.line.is_empty() && !self.overflowed {
            self.sse_line();
        }
        self.found.or_else(|| {
            serde_json::from_slice::<Value>(&self.raw)
                .ok()
                .and_then(|v| tokens_from_value(&v))
        })
    }
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.feed(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Dec {
    Plain(Sink),
    Gzip(GzDecoder<Sink>),
    Deflate(ZlibDecoder<Sink>),
    Brotli(Box<DecompressorWriter<Sink>>),
    Failed(Sink),
}

pub struct OpenAiScanner(Option<Dec>);

impl OpenAiScanner {
    pub fn new(encoding: Option<&str>) -> Self {
        let sink = Sink::default();
        OpenAiScanner(Some(
            match encoding.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
                Some("gzip") | Some("x-gzip") => Dec::Gzip(GzDecoder::new(sink)),
                Some("deflate") => Dec::Deflate(ZlibDecoder::new(sink)),
                Some("br") => Dec::Brotli(Box::new(DecompressorWriter::new(sink, 4096))),
                _ => Dec::Plain(sink),
            },
        ))
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        let Some(dec) = self.0.take() else { return };
        self.0 = Some(match dec {
            Dec::Plain(mut s) => {
                s.feed(chunk);
                Dec::Plain(s)
            }
            Dec::Gzip(mut d) => match d.write_all(chunk) {
                Ok(()) => Dec::Gzip(d),
                Err(_) => Dec::Failed(std::mem::take(d.get_mut())),
            },
            Dec::Deflate(mut d) => match d.write_all(chunk) {
                Ok(()) => Dec::Deflate(d),
                Err(_) => Dec::Failed(std::mem::take(d.get_mut())),
            },
            Dec::Brotli(mut d) => match d.write_all(chunk) {
                Ok(()) => Dec::Brotli(d),
                Err(_) => Dec::Failed(std::mem::take(d.get_mut())),
            },
            failed => failed,
        });
    }

    /// Usage found (None when the reply carried none).
    pub fn finish(self) -> Option<Tokens> {
        let sink = match self.0? {
            Dec::Plain(s) | Dec::Failed(s) => s,
            Dec::Gzip(mut d) => {
                let _ = d.try_finish();
                std::mem::take(d.get_mut())
            }
            Dec::Deflate(mut d) => {
                let _ = d.try_finish();
                std::mem::take(d.get_mut())
            }
            Dec::Brotli(d) => match (*d).into_inner() {
                Ok(s) | Err(s) => s,
            },
        };
        sink.finish()
    }
}

/// OpenAI duration strings ("1s", "6m0s", "20ms", "1h2m3.5s") or plain seconds, in seconds.
pub fn parse_duration(text: &str) -> Option<f64> {
    let t = text.trim();
    if let Ok(secs) = t.parse::<f64>() {
        return (secs.is_finite() && secs >= 0.0).then_some(secs);
    }
    if t.is_empty() {
        return None;
    }
    let (mut total, mut rest) = (0.0, t);
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let n: f64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        let (scale, len) = if rest.starts_with("ms") {
            (0.001, 2)
        } else if rest.starts_with('h') {
            (3600.0, 1)
        } else if rest.starts_with('m') {
            (60.0, 1)
        } else if rest.starts_with('s') {
            (1.0, 1)
        } else {
            return None;
        };
        total += n * scale;
        rest = &rest[len..];
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("1s"), Some(1.0));
        assert_eq!(parse_duration("6m0s"), Some(360.0));
        assert_eq!(parse_duration("20ms"), Some(0.02));
        assert_eq!(parse_duration("1h2m3.5s"), Some(3723.5));
        assert_eq!(parse_duration("30"), Some(30.0));
        for bad in ["", "abc", "5x", "m", "-3"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
    }

    fn scan(body: &[u8], enc: Option<&str>) -> Option<Tokens> {
        let mut s = OpenAiScanner::new(enc);
        for part in body.chunks(7) {
            s.feed(part);
        }
        s.finish()
    }

    #[test]
    fn responses_sse_and_chat_json_and_chat_sse() {
        let sse = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":5,\"input_tokens_details\":{\"cached_tokens\":60}}}}\n\n";
        let t = scan(sse.as_bytes(), None).unwrap();
        assert_eq!(
            (t.input, t.output, t.cache_read, t.cache_write),
            (40, 5, 60, 0)
        );
        let chat = r#"{"usage":{"prompt_tokens":50,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":20}}}"#;
        let t = scan(chat.as_bytes(), None).unwrap();
        assert_eq!((t.input, t.output, t.cache_read), (30, 9, 20));
        let chunks = "data: {\"usage\":null}\n\ndata: {\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
        let t = scan(chunks.as_bytes(), None).unwrap();
        assert_eq!((t.input, t.output, t.cache_read), (10, 2, 0));
        assert!(scan(b"data: {\"usage\":null}\n\n", None).is_none());
        assert!(scan(b"not json", None).is_none());
    }

    #[test]
    fn cached_cannot_exceed_total_and_gzip_is_decoded() {
        let body = r#"{"usage":{"input_tokens":5,"output_tokens":1,"input_tokens_details":{"cached_tokens":9}}}"#;
        let t = scan(body.as_bytes(), None).unwrap();
        assert_eq!((t.input, t.cache_read), (0, 5));
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(body.as_bytes()).unwrap();
        let t = scan(&enc.finish().unwrap(), Some("gzip")).unwrap();
        assert_eq!((t.input, t.cache_read, t.output), (0, 5, 1));
    }
}
