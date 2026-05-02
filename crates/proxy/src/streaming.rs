//! SSE streaming passthrough with side-channel usage parsing.
//!
//! Spec §9.3 requires byte-fidelity passthrough of Anthropic SSE responses
//! while extracting usage from the `message_delta` event for post-stream
//! audit accounting. The two-tap pattern: each upstream chunk is cloned,
//! the original bytes yield downstream verbatim, and the clone feeds an
//! `eventsource-stream` parser that publishes a `Usage` value via `mpsc`
//! when `message_delta` arrives.

use bytes::Bytes;
use eventsource_stream::Eventsource;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;

/// Anthropic streaming usage extracted from the `message_delta` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnthropicUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// Wrap an upstream byte stream with byte-fidelity passthrough and a
/// side-channel SSE parser that publishes `AnthropicUsage` once the
/// `message_delta` event is observed.
///
/// Returns `(passthrough_stream, usage_rx)`. The caller must drive the
/// passthrough stream to completion before awaiting `usage_rx.recv()`;
/// the stream's terminal drop releases the side-channel sender, which
/// in turn terminates the parser task. If the upstream stream ends
/// without a `message_delta` event (partial / aborted / error), the
/// parser drops `usage_tx` without sending, and `usage_rx.recv()`
/// resolves to `None`.
pub fn passthrough_anthropic<S, E>(
    upstream: S,
) -> (impl Stream<Item = Result<Bytes, E>> + Send + 'static, mpsc::Receiver<AnthropicUsage>)
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: Send + Sync + 'static,
{
    let (usage_tx, usage_rx) = mpsc::channel(1);
    let (side_tx, side_rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);

    let downstream = async_stream::try_stream! {
        let mut s = std::pin::pin!(upstream);
        while let Some(chunk) = s.next().await {
            match chunk {
                Ok(bytes) => {
                    // Clone for the side-channel; yield the original bytes
                    // downstream so byte fidelity is preserved.
                    // try_send (not send): a slow eventsource parser must
                    // never block downstream byte emission. The side-channel
                    // is bounded at 64 chunks; if it fills, we drop the
                    // accounting tap rather than stall the response. Byte
                    // fidelity is unaffected; only `usage` may be missed,
                    // which the finalizer already handles as `None`.
                    let _ = side_tx.try_send(Ok(bytes.clone()));
                    yield bytes;
                }
                Err(e) => {
                    drop(side_tx);
                    Err(e)?;
                    return;
                }
            }
        }
        drop(side_tx);
    };

    tokio::spawn(async move {
        let side_stream = tokio_stream::wrappers::ReceiverStream::new(side_rx);
        let mut events = side_stream.eventsource();
        while let Some(ev) = events.next().await {
            let Ok(ev) = ev else { continue };
            if ev.event != "message_delta" {
                continue;
            }
            #[derive(Deserialize)]
            struct Wire {
                usage: Option<UsageWire>,
            }
            #[derive(Deserialize)]
            struct UsageWire {
                #[serde(default)]
                input_tokens: i64,
                #[serde(default)]
                output_tokens: i64,
            }
            if let Ok(parsed) = serde_json::from_str::<Wire>(&ev.data) {
                if let Some(u) = parsed.usage {
                    let _ = usage_tx
                        .send(AnthropicUsage {
                            input_tokens: u.input_tokens,
                            output_tokens: u.output_tokens,
                        })
                        .await;
                    return;
                }
            }
        }
        // Stream ended without a usable message_delta — drop usage_tx so
        // receivers observe `None`.
    });

    (downstream, usage_rx)
}

/// OpenAI streaming usage extracted from the terminal `usage` chunk that the
/// upstream emits when `stream_options.include_usage: true` is set on the
/// request. The chunk arrives as a regular SSE `data:` line with an empty
/// `choices` array and a populated `usage` object, just before `[DONE]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenAIUsage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// Wrap an upstream byte stream with byte-fidelity passthrough and a
/// side-channel SSE parser that publishes `OpenAIUsage` once a chunk
/// containing a top-level `usage` object is observed (and short-circuits
/// at `[DONE]`).
///
/// Returns `(passthrough_stream, usage_rx)`. Same contract as
/// `passthrough_anthropic`: drive the passthrough to completion before
/// awaiting `usage_rx.recv()`. If the stream closes without a usage-bearing
/// chunk (e.g., the request omitted `stream_options.include_usage` or the
/// connection aborted), `usage_rx.recv()` resolves to `None`.
pub fn passthrough_openai<S, E>(
    upstream: S,
) -> (impl Stream<Item = Result<Bytes, E>> + Send + 'static, mpsc::Receiver<OpenAIUsage>)
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: Send + Sync + 'static,
{
    let (usage_tx, usage_rx) = mpsc::channel(1);
    let (side_tx, side_rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);

    let downstream = async_stream::try_stream! {
        let mut s = std::pin::pin!(upstream);
        while let Some(chunk) = s.next().await {
            match chunk {
                Ok(bytes) => {
                    // Same try_send rationale as `passthrough_anthropic`:
                    // a slow eventsource parser must not block downstream
                    // byte emission. Bounded at 64 chunks; if it fills,
                    // we drop the accounting tap rather than stall the
                    // response. Byte fidelity is unaffected.
                    let _ = side_tx.try_send(Ok(bytes.clone()));
                    yield bytes;
                }
                Err(e) => {
                    drop(side_tx);
                    Err(e)?;
                    return;
                }
            }
        }
        drop(side_tx);
    };

    tokio::spawn(async move {
        let side_stream = tokio_stream::wrappers::ReceiverStream::new(side_rx);
        let mut events = side_stream.eventsource();
        while let Some(ev) = events.next().await {
            let Ok(ev) = ev else { continue };
            if ev.data == "[DONE]" {
                return;
            }
            #[derive(Deserialize)]
            struct Wire {
                usage: Option<UsageWire>,
            }
            #[derive(Deserialize)]
            struct UsageWire {
                #[serde(default)]
                prompt_tokens: i64,
                #[serde(default)]
                completion_tokens: i64,
            }
            if let Ok(parsed) = serde_json::from_str::<Wire>(&ev.data) {
                if let Some(u) = parsed.usage {
                    let _ = usage_tx
                        .send(OpenAIUsage {
                            prompt_tokens: u.prompt_tokens,
                            completion_tokens: u.completion_tokens,
                        })
                        .await;
                    return;
                }
            }
        }
        // Stream ended without a usable usage chunk — drop usage_tx so
        // receivers observe `None`.
    });

    (downstream, usage_rx)
}
