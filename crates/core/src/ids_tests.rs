use super::ids::*;
use uuid::Uuid;

#[test]
fn request_id_new_is_uuidv7_prefixed() {
    let id = RequestId::new();
    assert!(id.as_str().starts_with("swr_"));
    let raw = id.as_str().trim_start_matches("swr_");
    assert!(Uuid::parse_str(raw).is_ok());
}

#[test]
fn agent_id_validates_charset() {
    assert!(AgentId::parse("pr-review-agent").is_ok());
    assert!(AgentId::parse("a_b_1").is_ok());
    assert!(AgentId::parse("").is_err());
    assert!(AgentId::parse("white space").is_err());
    assert!(AgentId::parse("Cap.s/are/banned").is_err());
}

#[test]
fn cap_id_round_trips_serde() {
    let id = CapId::parse("monthly_pr_review").unwrap();
    let s = serde_json::to_string(&id).unwrap();
    let back: CapId = serde_json::from_str(&s).unwrap();
    assert_eq!(id, back);
}

#[test]
fn approval_id_is_unique_per_call() {
    let a = ApprovalId::new();
    let b = ApprovalId::new();
    assert_ne!(a, b);
    assert!(a.as_str().starts_with("swa_"));
}
