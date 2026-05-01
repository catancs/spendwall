use crate::commands;
use tempfile::tempdir;

#[test]
fn stop_no_pid_file_returns_ok_with_message() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let res = commands::stop(&path);
    assert!(res.is_ok());
}
