use state::Tokens;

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
