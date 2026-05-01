use super::header::{extract_spendwall_metadata, strip_spendwall_headers};
use http::header::{HeaderName, HeaderValue};
use http::HeaderMap;

fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut m = HeaderMap::new();
    for (k, v) in pairs {
        m.insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    m
}

#[test]
fn extracts_agent_id_from_spendwall_agent_header() {
    let h = hm(&[("spendwall-agent", "agent-001")]);
    let meta = extract_spendwall_metadata(&h);
    assert_eq!(meta.agent_id.as_deref(), Some("agent-001"));
}

#[test]
fn extracts_multiple_tags_with_strip_prefix() {
    let h = hm(&[
        ("spendwall-tag-customer_id", "acme-corp"),
        ("spendwall-tag-feature", "search"),
        ("authorization", "Bearer x"),
    ]);
    let meta = extract_spendwall_metadata(&h);
    assert_eq!(meta.tags.get("customer_id"), Some(&"acme-corp".to_string()));
    assert_eq!(meta.tags.get("feature"), Some(&"search".to_string()));
    assert_eq!(meta.tags.len(), 2);
}

#[test]
fn missing_agent_returns_none_does_not_fail() {
    let h = hm(&[("authorization", "Bearer x")]);
    let meta = extract_spendwall_metadata(&h);
    assert!(meta.agent_id.is_none());
    assert!(meta.tags.is_empty());
}

#[test]
fn strip_spendwall_headers_removes_agent_and_tags_keeps_rest() {
    let mut h = hm(&[
        ("spendwall-agent", "a"),
        ("spendwall-tag-x", "y"),
        ("authorization", "Bearer x"),
        ("user-agent", "client/1.0"),
    ]);
    strip_spendwall_headers(&mut h);
    assert!(!h.contains_key("spendwall-agent"));
    assert!(!h.contains_key("spendwall-tag-x"));
    assert!(h.contains_key("authorization"));
    assert!(h.contains_key("user-agent"));
}
