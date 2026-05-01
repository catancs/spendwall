use crate::commands;
use tempfile::tempdir;

#[test]
fn status_returns_offline_when_no_daemon() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let out = commands::status_inner(&path).unwrap();
    assert_eq!(out.status, "offline");
}
