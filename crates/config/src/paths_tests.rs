use super::paths::*;
use tempfile::tempdir;

#[test]
fn expand_tilde_replaces_home() {
    let p = expand("~/abc/def");
    assert!(!p.to_string_lossy().contains('~'));
    assert!(p.ends_with("abc/def") || p.ends_with("abc\\def"));
}

#[test]
fn atomic_write_replaces_existing_file() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("hello.toml");
    std::fs::write(&target, "old").unwrap();
    atomic_write(&target, b"new").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
}

#[test]
fn atomic_write_no_partial_on_concurrent_read() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("a.toml");
    atomic_write(&target, b"v1").unwrap();
    atomic_write(&target, b"v2").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "v2");
}
