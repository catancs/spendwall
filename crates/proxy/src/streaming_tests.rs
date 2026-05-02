#![allow(non_snake_case)]
use super::streaming::{passthrough_anthropic, passthrough_openai, AnthropicUsage, OpenAIUsage};
use bytes::Bytes;
use futures_util::StreamExt;

#[tokio::test]
async fn streaming__anthropic_passthrough_yields_input_bytes_verbatim() {
    let chunks = vec![
        Bytes::from_static(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-3-5-sonnet-20241022\",\"usage\":{\"input_tokens\":42,\"output_tokens\":0}}}\n\n"),
        Bytes::from_static(b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"),
        Bytes::from_static(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n"),
        Bytes::from_static(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":42,\"output_tokens\":7}}\n\n"),
        Bytes::from_static(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"),
    ];
    let upstream = futures_util::stream::iter(chunks.clone().into_iter().map(Ok::<_, std::io::Error>));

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
    let upstream = futures_util::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>));

    let (passthrough, mut usage_rx) = passthrough_anthropic(upstream);
    let _ = passthrough.collect::<Vec<_>>().await;

    // After passthrough fully drains, the side-channel sender drops, the
    // parser task observes EOF, drops `usage_tx`, and `recv` resolves to
    // `None`. We assert exactly that contract — accepting a timeout would
    // mask a leaked parser task that never cleaned up. 500ms is generous
    // slack for slow CI runners; the cleanup actually happens in microseconds.
    let result = tokio::time::timeout(std::time::Duration::from_millis(500), usage_rx.recv()).await;
    assert!(
        matches!(result, Ok(None)),
        "expected Ok(None) (parser cleanly observed EOF without message_delta), got {result:?}",
    );
}

#[tokio::test]
async fn streaming__openai_passthrough_yields_input_bytes_and_emits_usage() {
    let chunks = vec![
        Bytes::from_static(b"data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n"),
        Bytes::from_static(b"data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"),
        Bytes::from_static(b"data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":3,\"total_tokens\":14}}\n\n"),
        Bytes::from_static(b"data: [DONE]\n\n"),
    ];
    let upstream = futures_util::stream::iter(chunks.clone().into_iter().map(Ok::<_, std::io::Error>));

    let (passthrough, mut usage_rx) = passthrough_openai(upstream);
    let collected: Vec<Bytes> = passthrough.map(|r| r.unwrap()).collect().await;
    assert_eq!(collected, chunks);

    let u = usage_rx.recv().await.expect("usage in last chunk");
    assert_eq!(u, OpenAIUsage { prompt_tokens: 11, completion_tokens: 3 });
}

#[tokio::test]
async fn streaming__openai_done_without_usage_yields_no_usage() {
    let chunks = vec![
        Bytes::from_static(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n"),
        Bytes::from_static(b"data: [DONE]\n\n"),
    ];
    let upstream = futures_util::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>));

    let (passthrough, mut usage_rx) = passthrough_openai(upstream);
    let _ = passthrough.collect::<Vec<_>>().await;
    let result = tokio::time::timeout(std::time::Duration::from_millis(500), usage_rx.recv()).await;
    assert!(matches!(result, Ok(None)), "expected Ok(None), got {result:?}");
}
