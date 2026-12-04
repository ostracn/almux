use proxy::sse::tokens_from_sse;
use state::Tokens;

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
            cache_read: 0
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
            cache_read: 900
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
