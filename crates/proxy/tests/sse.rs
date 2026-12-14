use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use proxy::sse::{tokens_from_sse, UsageScanner};
use state::Tokens;
use std::io::Write;

const STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":0,\"output_tokens\":1}}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":3}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
);

#[test]
fn input_from_message_start_and_output_from_the_last_message_delta() {
    assert_eq!(
        tokens_from_sse(STREAM.as_bytes()),
        Tokens {
            input: 12,
            output: 5,
            cache_read: 0,
            cache_write: 0
        }
    );
}

#[test]
fn cache_read_tokens_are_counted() {
    let text = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4,\"cache_read_input_tokens\":900,\"output_tokens\":1}}}\n\n";
    assert_eq!(
        tokens_from_sse(text.as_bytes()),
        Tokens {
            input: 4,
            output: 1,
            cache_read: 900,
            cache_write: 0
        }
    );
}

#[test]
fn garbage_and_empty_bodies_give_zero() {
    assert_eq!(tokens_from_sse(b""), Tokens::default());
    assert_eq!(
        tokens_from_sse(b"data: {not json\n\n\xff\xfe"),
        Tokens::default()
    );
}

const START_EVENT: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\n";

fn scan_truncated(encoding: &str, mut compressed: Vec<u8>, trailer_bytes: usize) -> Tokens {
    compressed.truncate(compressed.len() - trailer_bytes);
    let mut scanner = UsageScanner::new(Some(encoding));
    scanner.feed(&compressed);
    scanner.finish()
}

#[test]
fn truncated_gzip_keeps_counted_tokens() {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(START_EVENT.as_bytes()).unwrap();
    let tokens = scan_truncated("gzip", encoder.finish().unwrap(), 8);
    assert_eq!(tokens.input, 7);
}

#[test]
fn truncated_deflate_keeps_counted_tokens() {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(START_EVENT.as_bytes()).unwrap();
    let tokens = scan_truncated("deflate", encoder.finish().unwrap(), 4);
    assert_eq!(tokens.input, 7);
}

#[test]
fn invalid_gzip_trailer_preserves_observed_usage_as_partial() {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(STREAM.as_bytes()).unwrap();
    encoder
        .write_all(b"data: {\"type\":\"message_stop\"}\n\n")
        .unwrap();
    let mut bytes = encoder.finish().unwrap();
    let trailer = bytes.len() - 8;
    bytes[trailer] ^= 1;
    let mut scanner = UsageScanner::new(Some("gzip"));
    scanner.feed(&bytes[..trailer]);
    scanner.feed(&bytes[trailer..]);
    let (usage, complete) = scanner.finish_usage();
    assert_eq!(usage.output, 5);
    assert!(!complete);
}
