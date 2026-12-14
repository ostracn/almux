use brotli::DecompressorWriter;
use flate2::write::{GzDecoder, ZlibDecoder};
use state::Tokens;
use std::io::Write;

const MAX_BUFFER_BYTES: usize = 8 * 1024 * 1024;
const BROTLI_BUFFER_BYTES: usize = 4096;

enum Mode {
    Undecided,
    Sse,
    Json,
}

#[derive(Default)]
struct Progress {
    input: bool,
    output: bool,
    stopped: bool,
}

struct Parser {
    mode: Mode,
    line: Vec<u8>,
    line_overflowed: bool,
    json: Vec<u8>,
    tokens: Tokens,
    consumed: u64,
    progress: Progress,
}

impl Parser {
    fn new() -> Parser {
        Parser {
            mode: Mode::Undecided,
            line: Vec::new(),
            line_overflowed: false,
            json: Vec::new(),
            tokens: Tokens::default(),
            consumed: 0,
            progress: Progress::default(),
        }
    }

    fn feed(&mut self, mut bytes: &[u8]) {
        self.consumed += bytes.len() as u64;
        if matches!(self.mode, Mode::Undecided) {
            bytes = bytes.trim_ascii_start();
            let Some(first) = bytes.first() else { return };
            self.mode = if *first == b'{' {
                Mode::Json
            } else {
                Mode::Sse
            };
        }
        match self.mode {
            Mode::Json => {
                let room = MAX_BUFFER_BYTES.saturating_sub(self.json.len());
                self.json.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
            _ => self.feed_sse(bytes),
        }
    }

    fn feed_sse(&mut self, bytes: &[u8]) {
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            if !self.line_overflowed {
                if self.line.len() + piece.len() > MAX_BUFFER_BYTES {
                    self.line_overflowed = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(piece);
                }
            }
            if piece.last() == Some(&b'\n') {
                self.finish_line();
            }
        }
    }

    fn finish_line(&mut self) {
        if !self.line_overflowed {
            apply_sse_line(
                &mut self.progress,
                &mut self.tokens,
                &String::from_utf8_lossy(&self.line),
            );
        }
        self.line.clear();
        self.line_overflowed = false;
    }

    fn finish(mut self) -> (Tokens, bool) {
        match self.mode {
            Mode::Json => json_tokens(&self.json).unwrap_or_default(),
            _ => {
                self.finish_line();
                (
                    self.tokens,
                    self.progress.input && self.progress.output && self.progress.stopped,
                )
            }
        }
    }
}

impl Write for Parser {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.feed(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Decoder {
    Plain(Parser),
    Gzip(GzDecoder<Parser>),
    Deflate(ZlibDecoder<Parser>),
    Brotli(Box<DecompressorWriter<Parser>>),
    Failed(Parser),
}

impl Decoder {
    fn parser(&self) -> &Parser {
        match self {
            Decoder::Plain(p) | Decoder::Failed(p) => p,
            Decoder::Gzip(d) => d.get_ref(),
            Decoder::Deflate(d) => d.get_ref(),
            Decoder::Brotli(d) => d.get_ref(),
        }
    }

    fn into_parser(self) -> (Parser, bool) {
        match self {
            Decoder::Plain(p) => (p, true),
            Decoder::Failed(p) => (p, false),
            Decoder::Gzip(mut d) => {
                let valid = d.try_finish().is_ok();
                (std::mem::replace(d.get_mut(), Parser::new()), valid)
            }
            Decoder::Deflate(mut d) => {
                let valid = d.try_finish().is_ok();
                (std::mem::replace(d.get_mut(), Parser::new()), valid)
            }
            Decoder::Brotli(d) => match (*d).into_inner() {
                Ok(p) => (p, true),
                Err(p) => (p, false),
            },
        }
    }
}

pub struct UsageScanner {
    decoder: Option<Decoder>,
}

impl UsageScanner {
    pub fn new(encoding: Option<&str>) -> UsageScanner {
        let parser = Parser::new();
        let decoder = match encoding.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
            Some("gzip") | Some("x-gzip") => Decoder::Gzip(GzDecoder::new(parser)),
            Some("deflate") => Decoder::Deflate(ZlibDecoder::new(parser)),
            Some("br") => Decoder::Brotli(Box::new(DecompressorWriter::new(
                parser,
                BROTLI_BUFFER_BYTES,
            ))),
            _ => Decoder::Plain(parser),
        };
        UsageScanner {
            decoder: Some(decoder),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        let Some(decoder) = self.decoder.take() else {
            return;
        };
        self.decoder = Some(match decoder {
            Decoder::Plain(mut p) => {
                p.feed(chunk);
                Decoder::Plain(p)
            }
            Decoder::Failed(p) => Decoder::Failed(p),
            compressed => feed_compressed(compressed, chunk),
        });
    }

    pub fn finish(self) -> Tokens {
        self.finish_usage().0
    }
    pub fn finish_usage(mut self) -> (Tokens, bool) {
        match self.decoder.take() {
            Some(decoder) => {
                let (parser, valid) = decoder.into_parser();
                let (tokens, complete) = parser.finish();
                (tokens, complete && valid)
            }
            None => Default::default(),
        }
    }
}

fn feed_compressed(mut decoder: Decoder, chunk: &[u8]) -> Decoder {
    let written = match &mut decoder {
        Decoder::Gzip(d) => d.write_all(chunk),
        Decoder::Deflate(d) => d.write_all(chunk),
        Decoder::Brotli(d) => d.write_all(chunk),
        _ => Ok(()),
    };
    if written.is_ok() {
        return decoder;
    }
    if decoder.parser().consumed > 0 {
        return Decoder::Failed(decoder.into_parser().0);
    }
    let mut plain = Parser::new();
    plain.feed(chunk);
    Decoder::Plain(plain)
}

fn json_tokens(body: &[u8]) -> Option<(Tokens, bool)> {
    let value = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let usage = &value["usage"];
    Some((
        Tokens {
            cache_write: usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            input: usage["input_tokens"].as_u64().unwrap_or(0),
            output: usage["output_tokens"].as_u64().unwrap_or(0),
            cache_read: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
        },
        usage["input_tokens"].is_u64() && usage["output_tokens"].is_u64(),
    ))
}

fn apply_sse_line(progress: &mut Progress, tokens: &mut Tokens, line: &str) {
    let Some(data) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else {
        return;
    };
    let Ok(event) = serde_json::from_str::<serde_json::Value>(data.trim()) else {
        return;
    };
    match event["type"].as_str() {
        Some("message_start") => {
            let usage = &event["message"]["usage"];
            progress.input = usage["input_tokens"].is_u64();
            tokens.cache_write = usage["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            tokens.input = usage["input_tokens"].as_u64().unwrap_or(0);
            tokens.cache_read = usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
            tokens.output = usage["output_tokens"].as_u64().unwrap_or(0);
        }
        Some("message_delta") => {
            if let Some(output) = event["usage"]["output_tokens"].as_u64() {
                progress.output = true;
                tokens.output = output;
            }
        }
        Some("message_stop") => progress.stopped = true,
        _ => {}
    }
}

pub fn tokens_from_sse(body: &[u8]) -> Tokens {
    let mut tokens = Tokens::default();
    for line in String::from_utf8_lossy(body).lines() {
        apply_sse_line(&mut Progress::default(), &mut tokens, line);
    }
    tokens
}
