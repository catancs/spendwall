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

#[test]
fn acquire_wins_then_second_observes_already_running() {
    let dir = tempdir().unwrap();
    let guard = match acquire(dir.path()).unwrap() {
        Acquire::Acquired(g) => g,
        Acquire::AlreadyRunning(_) => panic!("first acquire must win"),
    };
    // flock(2) treats fds from separate open()s independently, even within
    // one process — so this models a second daemon process faithfully.
    match acquire(dir.path()).unwrap() {
        Acquire::AlreadyRunning(pid) => assert_eq!(pid, Some(std::process::id())),
        Acquire::Acquired(_) => panic!("second acquire must observe the lock"),
    }
    drop(guard);
    // Dropping the guard releases the lock — the kernel does this drop for us
    // on ANY process exit (including SIGKILL), so locks can never go stale.
    assert!(matches!(acquire(dir.path()).unwrap(), Acquire::Acquired(_)));
}

#[test]
fn acquire_writes_own_pid_into_file() {
    let dir = tempdir().unwrap();
    let _guard = acquire(dir.path()).unwrap();
    assert_eq!(read_pid(&dir.path().join("spendwall.pid")).unwrap(), std::process::id());
}
