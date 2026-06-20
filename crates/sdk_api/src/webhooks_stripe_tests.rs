#![allow(non_snake_case)]
//! Tests for the Stripe webhook signature verifier and event parser.
//!
//! All test vectors are computed inside the test (not hand-written) so
//! they remain self-consistent with the implementation. Stripe's signing
//! reference: `signed_payload = format!("{t}.{body_str}")`, then
//! `hex(HMAC-SHA256(secret, signed_payload))`.

use crate::webhooks_stripe::{parse_event, verify_signature, SignatureError, StripeEvent};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn sign(secret: &str, body: &[u8], t: i64) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    let mut payload = Vec::new();
    payload.extend_from_slice(t.to_string().as_bytes());
    payload.push(b'.');
    payload.extend_from_slice(body);
    mac.update(&payload);
    hex::encode(mac.finalize().into_bytes())
}

#[test]
fn verifies_valid_signature_within_tolerance() {
    let secret = "whsec_test";
    let body = br#"{"hello":"world"}"#;
    let t: i64 = 1_700_000_000;
    let v1 = sign(secret, body, t);
    let header = format!("t={t},v1={v1}");
    verify_signature(secret, &header, body, t + 60, 300).unwrap();
}

#[test]
fn rejects_replay_outside_tolerance() {
    let secret = "whsec_test";
    let body = br#"{"hello":"world"}"#;
    let t: i64 = 1_700_000_000;
    let v1 = sign(secret, body, t);
    let header = format!("t={t},v1={v1}");
    // now is 400s past t; tolerance 300 → replay.
    let err = verify_signature(secret, &header, body, t + 400, 300).unwrap_err();
    assert_eq!(err, SignatureError::Replay);
}

#[test]
fn rejects_extreme_timestamp_without_overflow_panic() {
    // Regression: a Stripe-Signature with `t=i64::MIN` previously tripped a
    // debug-build overflow panic on `now - t` before the saturating fix.
    // Saturating arithmetic now treats out-of-range drift as Replay rather
    // than panicking.
    let header = format!("t={},v1={}", i64::MIN, "00".repeat(32));
    let err = verify_signature("whsec_test", &header, b"{}", 1_700_000_000, 300).unwrap_err();
    assert_eq!(err, SignatureError::Replay);
    // i64::MAX symmetric case.
    let header2 = format!("t={},v1={}", i64::MAX, "00".repeat(32));
    let err2 = verify_signature("whsec_test", &header2, b"{}", 1_700_000_000, 300).unwrap_err();
    assert_eq!(err2, SignatureError::Replay);
}

#[test]
fn rejects_invalid_signature() {
    let secret = "whsec_test";
    let body = br#"{"hello":"world"}"#;
    let t: i64 = 1_700_000_000;
    // 64 hex chars (a valid SHA-256 hex length) but a wrong digest.
    let bogus = "deadbeef".repeat(8);
    let header = format!("t={t},v1={bogus}");
    let err = verify_signature(secret, &header, body, t, 300).unwrap_err();
    assert_eq!(err, SignatureError::Invalid);
}

#[test]
fn rejects_malformed_header_missing_t() {
    let secret = "whsec_test";
    let body = b"{}";
    let header = "v1=abc"; // no t=
    let err = verify_signature(secret, header, body, 1_700_000_000, 300).unwrap_err();
    assert_eq!(err, SignatureError::Malformed);
}

#[test]
fn rejects_malformed_header_missing_v1() {
    let secret = "whsec_test";
    let body = b"{}";
    let header = "t=1700000000"; // no v1=
    let err = verify_signature(secret, header, body, 1_700_000_000, 300).unwrap_err();
    assert_eq!(err, SignatureError::Malformed);
}

#[test]
fn rejects_malformed_header_no_equals() {
    let secret = "whsec_test";
    let body = b"{}";
    let header = "garbage"; // no key=value form at all
    let err = verify_signature(secret, header, body, 1_700_000_000, 300).unwrap_err();
    assert_eq!(err, SignatureError::Malformed);
}

#[test]
fn accepts_one_of_multiple_v1_entries() {
    let secret = "whsec_test";
    let body = br#"{"hello":"world"}"#;
    let t: i64 = 1_700_000_000;
    let real = sign(secret, body, t);
    // Wrong digest first (rotation: an old signing secret is being phased out),
    // correct digest second.
    let header = format!("t={t},v1={wrong},v1={real}", wrong = "00".repeat(32), real = real);
    verify_signature(secret, &header, body, t + 5, 300).unwrap();
}

// ---- event parsing ---------------------------------------------------------

#[test]
fn parse_invoice_finalized_extracts_lines() {
    // Real-shaped Stripe `invoice.finalized` JSON, trimmed to the fields
    // we consume.
    let body = br#"{
        "id": "evt_1",
        "type": "invoice.finalized",
        "data": {
            "object": {
                "id": "in_abc123",
                "lines": {
                    "data": [
                        {"id": "il_1", "amount": 12345},
                        {"id": "il_2", "amount": 678}
                    ]
                }
            }
        }
    }"#;
    let evt = parse_event(body).unwrap();
    let StripeEvent::InvoiceFinalized(inv) = evt else { panic!("expected InvoiceFinalized") };
    assert_eq!(inv.invoice_id, "in_abc123");
    assert_eq!(inv.lines.len(), 2);
    assert_eq!(inv.lines[0].line_id, "il_1");
    assert_eq!(inv.lines[0].amount_cents, 12345);
    assert_eq!(inv.lines[1].line_id, "il_2");
    assert_eq!(inv.lines[1].amount_cents, 678);
}

#[test]
fn parse_unknown_event_returns_other() {
    let body = br#"{
        "id": "evt_2",
        "type": "customer.subscription.created",
        "data": {"object": {"id": "sub_xyz"}}
    }"#;
    let evt = parse_event(body).unwrap();
    assert_eq!(evt, StripeEvent::Other);
}

// ---- handler-level integration --------------------------------------------

mod handler {
    use super::*;
    use crate::routes::{build_router, SdkApiState};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use spendwall_audit::AuditWriter;
    use spendwall_policy::{types::PolicyState, PolicyEngine};
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn state_with_secret(
        secret: &str,
    ) -> (SdkApiState, tokio::sync::mpsc::Receiver<spendwall_audit::reconcile_stripe::InvoiceFinalized>) {
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
        std::mem::forget(dir);
        let (stripe_tx, stripe_rx) = tokio::sync::mpsc::channel(64);
        let s = SdkApiState {
            policy: PolicyEngine::spawn(PolicyState::default()),
            audit_tx: Arc::new(handle.sender()),
            bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens([
                "swk_test".to_string()
            ])),
            pricing: spendwall_config::PricingHandle::default(),
            stripe_secret: secret.into(),
            stripe_tx,
            fail_open_on_policy_unavailable: true,
            users: spendwall_auth::UserStore::new(pool.clone()),
            sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
            min_password_len: 12,
            pool: pool.clone(),
            events: spendwall_panel::PanelEventSender::new(),
            alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
                vec![],
                pool.clone(),
                spendwall_alerts::DispatcherConfig::default(),
            )),
            anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
                spendwall_anomaly::AnomalyCfg::from_parts(
                    false,
                    0.3,
                    3.0,
                    20,
                    std::time::Duration::from_secs(3600),
                ),
            )),
            rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
        };
        (s, stripe_rx)
    }

    #[tokio::test]
    async fn handler_returns_503_when_secret_unset() {
        let (state, _rx) = state_with_secret("").await;
        let app = build_router(state);
        let req = Request::builder()
            .method("POST")
            .uri("/v1/webhooks/stripe")
            .header("stripe-signature", "t=1,v1=00")
            .body(Body::from("{}"))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn handler_forwards_invoice_finalized_to_channel() {
        let secret = "whsec_handler_test";
        let (state, mut rx) = state_with_secret(secret).await;
        let body = br#"{"id":"evt_1","type":"invoice.finalized","data":{"object":{"id":"in_h1","lines":{"data":[{"id":"il_h1","amount":4242}]}}}}"#;
        let t = chrono::Utc::now().timestamp();
        let v1 = sign(secret, body, t);
        let header = format!("t={t},v1={v1}");
        let app = build_router(state);
        let req = Request::builder()
            .method("POST")
            .uri("/v1/webhooks/stripe")
            .header("stripe-signature", header)
            .body(Body::from(body.to_vec()))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let inv = rx.recv().await.expect("event was forwarded to channel");
        assert_eq!(inv.invoice_id, "in_h1");
        assert_eq!(inv.lines.len(), 1);
        assert_eq!(inv.lines[0].line_id, "il_h1");
        assert_eq!(inv.lines[0].amount_cents, 4242);
    }

    #[tokio::test]
    async fn handler_returns_400_on_bad_signature() {
        let secret = "whsec_handler_test";
        let (state, _rx) = state_with_secret(secret).await;
        let app = build_router(state);
        let body = br#"{"id":"evt","type":"invoice.finalized","data":{"object":{"id":"in_x"}}}"#;
        let t = chrono::Utc::now().timestamp();
        // 64 hex chars but wrong HMAC.
        let bogus = "deadbeef".repeat(8);
        let header = format!("t={t},v1={bogus}");
        let req = Request::builder()
            .method("POST")
            .uri("/v1/webhooks/stripe")
            .header("stripe-signature", header)
            .body(Body::from(body.to_vec()))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn handler_acks_other_event_types_with_200() {
        let secret = "whsec_handler_test";
        let (state, mut rx) = state_with_secret(secret).await;
        let body =
            br#"{"id":"evt_2","type":"customer.subscription.created","data":{"object":{"id":"sub_x"}}}"#;
        let t = chrono::Utc::now().timestamp();
        let v1 = sign(secret, body, t);
        let header = format!("t={t},v1={v1}");
        let app = build_router(state);
        let req = Request::builder()
            .method("POST")
            .uri("/v1/webhooks/stripe")
            .header("stripe-signature", header)
            .body(Body::from(body.to_vec()))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // Channel must NOT have received anything for non-invoice events.
        assert!(rx.try_recv().is_err());
    }
}
