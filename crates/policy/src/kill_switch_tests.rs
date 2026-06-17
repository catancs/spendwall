use super::kill_switch::*;
use spendwall_core::AgentId;

#[tokio::test]
async fn token_for_new_agent_is_uncancelled() {
    let m = KillSwitchMap::new();
    let t = m.token_for(&AgentId::parse("a").unwrap());
    assert!(!t.is_cancelled());
}

#[tokio::test]
async fn cancel_agent_propagates() {
    let m = KillSwitchMap::new();
    let id = AgentId::parse("a").unwrap();
    let t1 = m.token_for(&id);
    m.cancel(&id, "oops".into());
    assert!(t1.is_cancelled());
}

#[tokio::test]
async fn stopped_agents_lists_only_cancelled() {
    let m = KillSwitchMap::new();
    let a = AgentId::parse("a").unwrap();
    let b = AgentId::parse("b").unwrap();
    let _ = m.token_for(&a); // touched, not cancelled
    let _ = m.token_for(&b);
    m.cancel(&b, "test".into());
    let stopped = m.stopped_agents();
    assert_eq!(stopped, vec![b]);
}

#[tokio::test]
async fn release_replaces_token_so_old_holders_stay_cancelled() {
    let m = KillSwitchMap::new();
    let id = AgentId::parse("a").unwrap();
    let old = m.token_for(&id);
    m.cancel(&id, "x".into());
    m.release(&id);
    let new = m.token_for(&id);
    assert!(old.is_cancelled());
    assert!(!new.is_cancelled());
}
