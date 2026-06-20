use super::{RateLimitsFile, RateLimitsFileError};
use std::io::Write;

fn write_tmp(contents: &str) -> tempfile::NamedTempFile {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(contents.as_bytes()).unwrap();
    f
}

#[test]
fn loads_single_rule_with_scope() {
    let f = write_tmp(
        r#"
[[ratelimit]]
id = "per-key-rpm"
window_secs = 60
max_requests = 100
max_tokens = 200000

[ratelimit.scope]
key_id = "*"
provider = "anthropic"
"#,
    );
    let parsed = RateLimitsFile::load_from_path(f.path()).unwrap();
    assert_eq!(parsed.ratelimits.len(), 1);
    let r = &parsed.ratelimits[0];
    assert_eq!(r.id, "per-key-rpm");
    assert_eq!(r.window_secs, 60);
    assert_eq!(r.max_requests, Some(100));
    assert_eq!(r.max_tokens, Some(200_000));
    assert_eq!(r.scope.provider.as_deref(), Some("anthropic"));
}

#[test]
fn scope_defaults_to_match_all() {
    let f = write_tmp(
        r#"
[[ratelimit]]
id = "global"
window_secs = 1
max_requests = 5
"#,
    );
    let parsed = RateLimitsFile::load_from_path(f.path()).unwrap();
    let r = &parsed.ratelimits[0];
    // omitted [ratelimit.scope] => default (all-None) predicate.
    assert_eq!(r.scope, spendwall_core::ScopePredicate::default());
    assert_eq!(r.max_requests, Some(5));
    assert_eq!(r.max_tokens, None);
}

#[test]
fn missing_file_yields_empty() {
    let path = std::path::Path::new("/tmp/spendwall_ratelimits_missing_definitely_not_here.toml");
    let parsed = RateLimitsFile::load_from_path(path).unwrap();
    assert!(parsed.ratelimits.is_empty());
}

#[test]
fn empty_file_yields_empty() {
    let f = write_tmp("");
    let parsed = RateLimitsFile::load_from_path(f.path()).unwrap();
    assert!(parsed.ratelimits.is_empty());
}

#[test]
fn rejects_duplicate_ids() {
    let f = write_tmp(
        r#"
[[ratelimit]]
id = "x"
window_secs = 60
max_requests = 10

[[ratelimit]]
id = "x"
window_secs = 30
max_tokens = 100
"#,
    );
    match RateLimitsFile::load_from_path(f.path()) {
        Err(RateLimitsFileError::DuplicateId(id)) => assert_eq!(id, "x"),
        other => panic!("expected DuplicateId, got {other:?}"),
    }
}

#[test]
fn rejects_zero_window() {
    let f = write_tmp(
        r#"
[[ratelimit]]
id = "x"
window_secs = 0
max_requests = 10
"#,
    );
    assert!(matches!(
        RateLimitsFile::load_from_path(f.path()),
        Err(RateLimitsFileError::ZeroWindow(id)) if id == "x"
    ));
}

#[test]
fn rejects_rule_with_no_limit() {
    let f = write_tmp(
        r#"
[[ratelimit]]
id = "x"
window_secs = 60
"#,
    );
    assert!(matches!(
        RateLimitsFile::load_from_path(f.path()),
        Err(RateLimitsFileError::NoLimit(id)) if id == "x"
    ));
}

#[test]
fn parse_errors_surface_not_swallowed() {
    let f = write_tmp("this is not = valid = toml");
    assert!(matches!(RateLimitsFile::load_from_path(f.path()), Err(RateLimitsFileError::Toml(_))));
}
