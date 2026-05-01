use crate::commands;
use tempfile::tempdir;

#[test]
fn status_returns_offline_when_no_daemon() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let out = commands::status_inner(&path).unwrap();
    assert_eq!(out.status, "offline");
}

#[test]
fn panel_no_open_returns_url() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();
    let url = commands::panel_inner(&path).unwrap();
    assert!(url.starts_with("http://127.0.0.1:"));
}
