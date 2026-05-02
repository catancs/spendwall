#![allow(non_snake_case)]
use super::streaming::{passthrough_anthropic, AnthropicUsage};
use bytes::Bytes;
use futures::StreamExt;

#[tokio::test]
async fn streaming__anthropic_passthrough_yields_input_bytes_verbatim() {
    let chunks = vec![
        Bytes::from_static(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-3-5-sonnet-20241022\",\"usage\":{\"input_tokens\":42,\"output_tokens\":0}}}\n\n"),
        Bytes::from_static(b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"),
        Bytes::from_static(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n"),
        Bytes::from_static(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":42,\"output_tokens\":7}}\n\n"),
        Bytes::from_static(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"),
    ];
    let upstream = futures::stream::iter(chunks.clone().into_iter().map(Ok::<_, std::io::Error>));

    let (passthrough, mut usage_rx) = passthrough_anthropic(upstream);
    let collected: Vec<Bytes> = passthrough.map(|r| r.unwrap()).collect().await;

    assert_eq!(collected, chunks, "byte-for-byte passthrough");

    let usage = usage_rx.recv().await.expect("usage should be reported");
    assert_eq!(usage, AnthropicUsage { input_tokens: 42, output_tokens: 7 });
}

#[tokio::test]
async fn streaming__anthropic_partial_stream_aborted_yields_no_usage() {
    let chunks = vec![
        Bytes::from_static(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"x\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n"),
        Bytes::from_static(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n"),
    ];
    let upstream = futures::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>));

    let (passthrough, mut usage_rx) = passthrough_anthropic(upstream);
    let _ = passthrough.collect::<Vec<_>>().await;

    let timed_out = tokio::time::timeout(std::time::Duration::from_millis(50), usage_rx.recv()).await;
    assert!(matches!(timed_out, Err(_) | Ok(None)), "no usage on aborted stream");
}
