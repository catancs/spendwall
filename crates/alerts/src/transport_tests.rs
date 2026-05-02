//! Tests for transport implementations (Slack, email render).

use crate::{Alert, AlertKind, Severity, SlackTransport, Transport, TransportError};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sample_alert() -> Alert {
    Alert {
        ts: chrono::Utc::now(),
        kind: AlertKind::CapAlert,
        severity: Severity::Warning,
        payload: json!({ "agent_id": "a1", "message": "approaching daily cap" }),
    }
}

#[tokio::test]
async fn slack_post_renders_warning_attachment_and_returns_ok_on_2xx() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/services/T0/B0/abc"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&server)
        .await;

    let webhook = format!("{}/services/T0/B0/abc", server.uri());
    let t = SlackTransport::new(webhook);
    t.deliver(&sample_alert()).await.unwrap();
}

#[tokio::test]
async fn slack_4xx_is_permanent() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let t = SlackTransport::new(format!("{}/x", server.uri()));
    let err = t.deliver(&sample_alert()).await.unwrap_err();
    assert!(matches!(err, TransportError::Permanent(_)), "got {err:?}");
}

#[tokio::test]
async fn slack_5xx_is_retryable() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
    let t = SlackTransport::new(format!("{}/x", server.uri()));
    let err = t.deliver(&sample_alert()).await.unwrap_err();
    assert!(matches!(err, TransportError::Retryable(_)), "got {err:?}");
}

#[tokio::test]
async fn slack_408_is_retryable() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(408)).mount(&server).await;
    let t = SlackTransport::new(format!("{}/x", server.uri()));
    let err = t.deliver(&sample_alert()).await.unwrap_err();
    assert!(matches!(err, TransportError::Retryable(_)), "got {err:?}");
}

#[tokio::test]
async fn email_renders_subject_and_body_from_alert() {
    use crate::transport::email::{EmailConfig, EmailTransport};
    let cfg = EmailConfig {
        from: "spendwall@example.test".into(),
        to: vec!["ops@example.test".into()],
        smtp_host: "127.0.0.1".into(),
        smtp_port: 1, // unreachable on purpose — we only test rendering
        smtp_user: None,
        smtp_pass: None,
    };
    let t = EmailTransport::new(cfg).expect("valid config");
    let rendered = t.render_for_test(&sample_alert());
    assert!(rendered.subject.contains("Cap Alert"), "{}", rendered.subject);
    assert!(rendered.body.contains("approaching daily cap"));
    assert!(rendered.body.contains("agent_id: a1"));
}

#[tokio::test]
async fn email_transport_rejects_empty_recipients() {
    use crate::transport::email::{EmailConfig, EmailConfigError, EmailTransport};
    let cfg = EmailConfig {
        from: "spendwall@example.test".into(),
        to: vec![],
        smtp_host: "127.0.0.1".into(),
        smtp_port: 587,
        smtp_user: None,
        smtp_pass: None,
    };
    let err = EmailTransport::new(cfg).unwrap_err();
    assert!(matches!(err, EmailConfigError::NoRecipients));
}
