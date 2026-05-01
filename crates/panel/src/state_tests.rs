use super::AppState;
use spendwall_core::AgentId;

#[tokio::test]
async fn app_state_exposes_kill_switch_per_agent_token() {
    let state = AppState::for_test().await;
    let agent = AgentId::parse("test-agent").unwrap();
    let token1 = state.kill_switch.token_for(&agent);
    let token2 = state.kill_switch.token_for(&agent);
    assert!(!token1.is_cancelled());
    state.kill_switch.cancel(&agent, "manual".into());
    assert!(token1.is_cancelled());
    assert!(token2.is_cancelled());
}
