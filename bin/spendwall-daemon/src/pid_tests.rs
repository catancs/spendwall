use super::pid::*;
use tempfile::tempdir;

#[test]
fn write_then_read_round_trips_current_pid() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("p.pid");
    write_pid(&path).unwrap();
    let pid = read_pid(&path).unwrap();
    assert_eq!(pid, std::process::id());
}

#[test]
fn already_running_false_for_nonexistent() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nope.pid");
    assert!(!already_running(&path));
}

#[test]
fn already_running_false_for_stale_pid() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("p.pid");
    std::fs::write(&path, "999999999").unwrap();
    assert!(!already_running(&path));
}
