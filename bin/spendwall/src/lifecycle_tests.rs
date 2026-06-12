use crate::commands;
use tempfile::tempdir;

#[test]
fn stop_no_pid_file_returns_ok_with_message() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let res = commands::stop(&path);
    assert!(res.is_ok());
}

#[test]
fn stop_leaves_pid_file_in_place() {
    let dir = tempdir().unwrap();
    // A dead PID: kill() is a no-op, but stop() must not delete the file —
    // the daemon's flock, not the file's existence, is the liveness truth.
    let pid_path = dir.path().join("spendwall.pid");
    std::fs::write(&pid_path, "999999999").unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::stop(&path).unwrap();
    assert!(pid_path.exists());
}
