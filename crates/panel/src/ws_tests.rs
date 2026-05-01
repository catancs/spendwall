use crate::server::build_router;
use crate::ws::PanelEvent;
use crate::AppState;
use axum_test::{TestServer, TestServerConfig, Transport};

#[tokio::test(flavor = "multi_thread")]
async fn ws_subscribers_receive_events() {
    let state = AppState::for_test().await;
    let sender = state.events.clone();
    let app = build_router(state);
    // WebSockets require an HTTP transport; the default in-process transport
    // (tower::util::Oneshot) doesn't support protocol upgrades.
    let config = TestServerConfig {
        transport: Some(Transport::HttpRandomPort),
        ..TestServerConfig::default()
    };
    let server = TestServer::new_with_config(app, config).unwrap();
    let mut ws = server.get_websocket("/api/events").await.into_websocket().await;

    sender.send(PanelEvent::SpendObserved { agent_id: "a".into(), cost_cents: 5 });
    ws.assert_receive_text_contains("spend_observed").await;
}
