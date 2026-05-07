//! Stripe webhook ingestion: signature verification + event parsing + Axum
//! handler for `POST /v1/webhooks/stripe`.
//!
//! # Why this lives in `sdk_api` and not `proxy`
//!
//! Stripe webhooks are an admin/control-plane surface, not a per-request hot
//! path. They share the SDK API's bearer-authed UDS listener for M1. In
//! production, exposing this on the public internet (where Stripe POSTs to
//! it) requires a reverse proxy in front of the UDS — that's intentionally
//! deferred until the daemon grows a public TCP listener for the control
//! plane. M1 keeps the route on UDS so it's *defined and tested* but only
//! reachable by local processes that already hold a bearer token (Stripe
//! itself can't reach UDS).
//!
//! # Why we own typed events here, not in `audit`
//!
//! The `InvoiceFinalized` and `InvoiceLine` types live in
//! `spendwall_audit::reconcile_stripe` so the parser (here) and the
//! reconciler (there) share one definition. `sdk_api` already depends on
//! `audit`, so we re-export only what we need.
//!
//! # Replay protection and rotation
//!
//! Stripe documents the `Stripe-Signature` header as
//! `t=<unix-seconds>,v1=<hex_hmac>[,v1=<another>]` — multiple `v1=` entries
//! may appear during signing-secret rotation; ANY match is accepted.
//! `t` outside `tolerance_secs` of the verifier's `now_unix` returns
//! `SignatureError::Replay`. The HMAC compare is constant-time
//! (`Hmac::verify_slice`) so the verifier cannot be timing-side-channel'd.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use spendwall_audit::reconcile_stripe::{InvoiceFinalized, InvoiceLine};
use thiserror::Error;

use crate::routes::SdkApiState;

type HmacSha256 = Hmac<Sha256>;

/// Failure modes of `verify_signature`. Distinguished so the caller can map
/// each to a different observability tag if needed; the public handler
/// flattens them all to `400 Bad Request` (Stripe's recommended response
/// for any signature-failure cause).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SignatureError {
    #[error("missing or malformed Stripe-Signature header")]
    Malformed,
    #[error("invalid signature")]
    Invalid,
    #[error("timestamp outside tolerance — possible replay")]
    Replay,
}

/// Verifies a `Stripe-Signature` header against `body` using HMAC-SHA256
/// keyed by `secret`. The header's format per Stripe's signing reference is:
///
/// ```text
/// t=<unix>,v1=<hex_hmac>[,v1=<another>]
/// ```
///
/// `t` is compared against `now_unix` with `tolerance_secs` slack on each
/// side; this defeats replay attacks. Multiple `v1=` entries are accepted
/// during a signing-secret rotation window — we return Ok if ANY of them
/// match the computed HMAC, and `Invalid` only when none do.
///
/// `tolerance_secs` is parameterized so tests can drive the replay branch
/// deterministically. Production callers should pass `300` (Stripe's
/// recommended default).
pub fn verify_signature(
    secret: &str,
    signature_header: &str,
    body: &[u8],
    now_unix: i64,
    tolerance_secs: i64,
) -> Result<(), SignatureError> {
    // Parse t=… and collect all v1=… entries.
    let mut t: Option<i64> = None;
    let mut v1s: Vec<&str> = Vec::new();
    for part in signature_header.split(',') {
        let (k, v) = part.split_once('=').ok_or(SignatureError::Malformed)?;
        match k.trim() {
            "t" => {
                t = Some(v.trim().parse::<i64>().map_err(|_| SignatureError::Malformed)?);
            }
            "v1" => v1s.push(v.trim()),
            // v0 is the legacy / non-actionable scheme; other unknown keys
            // are ignored per Stripe's forward-compat guidance.
            _ => {}
        }
    }
    let t = t.ok_or(SignatureError::Malformed)?;
    if v1s.is_empty() {
        return Err(SignatureError::Malformed);
    }

    // Replay window. We check both forward and backward drift: a clock-
    // skewed sender can produce `t` slightly ahead of `now`, which is fine
    // up to the same tolerance. Use saturating arithmetic so an attacker
    // sending `t=i64::MIN` cannot trip a debug-build overflow panic — any
    // out-of-range drift simply saturates to `i64::MAX` and falls through
    // the check as `Replay`.
    if now_unix.saturating_sub(t).saturating_abs() > tolerance_secs {
        return Err(SignatureError::Replay);
    }

    // Compute HMAC over `t.body` exactly per Stripe's signing reference.
    let signed_payload = {
        let mut s = Vec::with_capacity(20 + body.len());
        s.extend_from_slice(t.to_string().as_bytes());
        s.push(b'.');
        s.extend_from_slice(body);
        s
    };
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| SignatureError::Invalid)?;
    mac.update(&signed_payload);
    let computed = mac.finalize().into_bytes();

    // Constant-time compare against EACH provided v1 entry. We accept on
    // the first match; Mac::verify_slice does the constant-time work for us.
    for hex_sig in &v1s {
        let Ok(sig_bytes) = hex::decode(hex_sig) else {
            // Malformed hex in this entry — try the next.
            continue;
        };
        // Re-derive a fresh Mac because verify_slice consumes it.
        let mut mac2 = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| SignatureError::Invalid)?;
        mac2.update(&signed_payload);
        if mac2.verify_slice(&sig_bytes).is_ok() {
            // Sanity check that we agree with the first computation; this
            // is belt-and-suspenders and never fires unless verify_slice
            // itself is broken.
            debug_assert_eq!(computed.as_slice().len(), sig_bytes.len());
            return Ok(());
        }
    }
    Err(SignatureError::Invalid)
}

// -- Event parsing ---------------------------------------------------------

/// Parsed Stripe event. Only `invoice.finalized` is acted on for M1;
/// other event types parse to `Other` and the handler ACKs them with 200
/// (Stripe expects 2xx for any signed event we accept).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripeEvent {
    InvoiceFinalized(InvoiceFinalized),
    Other,
}

/// Minimal envelope we need to discriminate event type.
#[derive(Debug, Deserialize)]
struct EventEnvelope {
    #[serde(rename = "type")]
    type_: String,
    data: EventData,
}

#[derive(Debug, Deserialize)]
struct EventData {
    object: serde_json::Value,
}

/// Inner shape for `invoice.finalized` we care about. Stripe's real
/// payload is much larger; we extract only fields we use.
#[derive(Debug, Deserialize)]
struct InvoiceObject {
    id: String,
    #[serde(default)]
    lines: Option<InvoiceLines>,
}

#[derive(Debug, Deserialize)]
struct InvoiceLines {
    #[serde(default)]
    data: Vec<InvoiceLineRaw>,
}

#[derive(Debug, Deserialize)]
struct InvoiceLineRaw {
    id: String,
    /// Smallest currency unit (cents for USD). Stripe uses `i64` for this.
    amount: i64,
}

/// Parses the JSON body into a typed event. Unknown types return
/// `StripeEvent::Other`; only invalid JSON returns Err.
pub fn parse_event(body: &[u8]) -> Result<StripeEvent, serde_json::Error> {
    let env: EventEnvelope = serde_json::from_slice(body)?;
    if env.type_ != "invoice.finalized" {
        return Ok(StripeEvent::Other);
    }
    // For invoice.finalized, the inner object must deserialize cleanly.
    let inv: InvoiceObject = serde_json::from_value(env.data.object)?;
    let lines = inv
        .lines
        .map(|l| {
            l.data
                .into_iter()
                .map(|r| InvoiceLine { line_id: r.id, amount_cents: r.amount })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(StripeEvent::InvoiceFinalized(InvoiceFinalized { invoice_id: inv.id, lines }))
}

// -- Handler ---------------------------------------------------------------

/// `POST /v1/webhooks/stripe` handler.
///
/// Order of operations:
///   1. Reject with 503 if the signing secret is unset (handler refuses to
///      accept *any* events when not configured — never accept unsigned
///      payloads even if it would simplify ops).
///   2. Read `Stripe-Signature`; missing → 400.
///   3. `verify_signature` against the configured secret with a 300s
///      tolerance window.
///   4. `parse_event(body)`; JSON parse failure → 400.
///   5. `StripeEvent::Other` → 200 (Stripe wants 2xx for any signed event
///      we accept; we just don't act on it).
///   6. `InvoiceFinalized` → `try_send` onto the channel. Channel-full →
///      503 (Stripe retries up to 3 days; backpressure is fine).
///   7. Otherwise → 200.
///
/// `(StatusCode, &'static str)` is used as the error type instead of
/// `Response` so the handler stays small and the most-likely failure
/// branches are obvious from the signature.
pub async fn handle_stripe_webhook(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, (StatusCode, &'static str)> {
    if s.stripe_secret.is_empty() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "stripe webhook secret not configured"));
    }

    let header = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::BAD_REQUEST, "missing Stripe-Signature header"))?;

    let now = chrono::Utc::now().timestamp();
    if let Err(e) = verify_signature(&s.stripe_secret, header, &body, now, 300) {
        // Single tracing event so ops can grep "stripe webhook signature failed"
        // and see the failure mode without leaking the body.
        tracing::warn!(error = %e, "stripe webhook signature verification failed");
        return Err((StatusCode::BAD_REQUEST, "invalid signature"));
    }

    let event = match parse_event(&body) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!(error = %e, "stripe webhook JSON parse failed");
            return Err((StatusCode::BAD_REQUEST, "malformed event JSON"));
        }
    };

    match event {
        StripeEvent::Other => Ok(StatusCode::OK),
        StripeEvent::InvoiceFinalized(inv) => {
            match s.stripe_tx.try_send(inv) {
                Ok(()) => Ok(StatusCode::OK),
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    // Stripe will retry; we'd rather drop this attempt than
                    // block the handler thread on a stalled reconciler.
                    tracing::warn!("stripe webhook channel full; signaling backpressure (503)");
                    Err((StatusCode::SERVICE_UNAVAILABLE, "channel full; please retry"))
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    // Reconciler died — refuse to accept events we can't
                    // process. Logging at error so it's visible in ops.
                    tracing::error!("stripe webhook channel closed; reconciler is gone");
                    Err((StatusCode::SERVICE_UNAVAILABLE, "ingestion pipeline closed"))
                }
            }
        }
    }
}
