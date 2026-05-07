use super::caps_file::{CapsFile, CapsFileError};
use std::io::Write;

fn write_tmp(contents: &str) -> tempfile::NamedTempFile {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(contents.as_bytes()).unwrap();
    f
}

#[test]
fn loads_single_block_cap() {
    let f = write_tmp(
        r#"
[[cap]]
id = "daily-anthropic"
period = "1d"
limit_cents = 500
action = "block"

[cap.scope]
provider = "anthropic"
"#,
    );
    let parsed = CapsFile::load_from_path(f.path()).unwrap();
    assert_eq!(parsed.caps.len(), 1);
    let c = &parsed.caps[0];
    assert_eq!(c.id.as_str(), "daily-anthropic");
    assert_eq!(c.limit_cents, 500);
    assert_eq!(c.scope.provider.as_deref(), Some("anthropic"));
}

#[test]
fn missing_file_yields_empty() {
    let path = std::path::Path::new("/tmp/spendwall_caps_missing_definitely_not_here.toml");
    let parsed = CapsFile::load_from_path(path).unwrap();
    assert!(parsed.caps.is_empty());
}

#[test]
fn empty_file_yields_empty() {
    let f = write_tmp("");
    let parsed = CapsFile::load_from_path(f.path()).unwrap();
    assert!(parsed.caps.is_empty());
}

#[test]
fn rejects_duplicate_ids() {
    let f = write_tmp(
        r#"
[[cap]]
id = "x"
period = "1d"
limit_cents = 100
action = "alert"

[[cap]]
id = "x"
period = "1h"
limit_cents = 50
action = "block"
"#,
    );
    match CapsFile::load_from_path(f.path()) {
        Err(CapsFileError::DuplicateId(id)) => assert_eq!(id, "x"),
        other => panic!("expected DuplicateId, got {other:?}"),
    }
}

#[test]
fn parse_errors_surface_not_swallowed() {
    let f = write_tmp("this is not = valid = toml");
    assert!(matches!(CapsFile::load_from_path(f.path()), Err(CapsFileError::Toml(_))));
}
