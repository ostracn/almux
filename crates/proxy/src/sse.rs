use state::Tokens;
use std::io::Read;

pub fn decode(encoding: Option<&str>, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let decoded = match encoding.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
        Some("gzip") | Some("x-gzip") => flate2::read::GzDecoder::new(body).read_to_end(&mut out),
        Some("deflate") => flate2::read::ZlibDecoder::new(body).read_to_end(&mut out),
        Some("br") => brotli::Decompressor::new(body, 4096).read_to_end(&mut out),
        _ => return body.to_vec(),
    };
    if decoded.is_err() && out.is_empty() {
        return body.to_vec();
    }
    out
}

pub fn tokens_from_body(encoding: Option<&str>, body: &[u8]) -> Tokens {
    let plain = decode(encoding, body);
    if plain.trim_ascii_start().first() == Some(&b'{') {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&plain) {
            let usage = &value["usage"];
            return Tokens {
                input: usage["input_tokens"].as_u64().unwrap_or(0),
                output: usage["output_tokens"].as_u64().unwrap_or(0),
                cache_read: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
            };
        }
    }
    tokens_from_sse(&plain)
}

pub fn tokens_from_sse(body: &[u8]) -> Tokens {
    let mut tokens = Tokens::default();
    for line in String::from_utf8_lossy(body).lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<serde_json::Value>(data.trim()) else {
            continue;
        };
        match event["type"].as_str() {
            Some("message_start") => {
                let usage = &event["message"]["usage"];
                tokens.input = usage["input_tokens"].as_u64().unwrap_or(0);
                tokens.cache_read = usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
                tokens.output = usage["output_tokens"].as_u64().unwrap_or(0);
            }
            Some("message_delta") => {
                if let Some(output) = event["usage"]["output_tokens"].as_u64() {
                    tokens.output = output;
                }
            }
            _ => {}
        }
    }
    tokens
}
