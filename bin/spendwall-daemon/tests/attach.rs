//! E2E pin for the daemon's attach path: a second `spendwall-daemon` start
//! against a config dir whose flock is already held must report the live
//! daemon and exit 0 ("attach"), not error out. Deterministic: the attaching
//! process exits before building the tokio runtime or binding anything.

#[cfg(unix)]
#[test]
fn second_daemon_attaches_and_exits_zero() {
    let dir = tempfile::tempdir().unwrap();

    // Hold the singleton lock in-process, standing in for a live daemon.
    let _guard = match spendwall_daemon::pid::acquire(dir.path()).unwrap() {
        spendwall_daemon::pid::Acquire::Acquired(g) => g,
        spendwall_daemon::pid::Acquire::AlreadyRunning(pid) => {
            panic!("fresh tempdir unexpectedly locked (pid {pid:?})")
        }
    };

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_spendwall-daemon"))
        .arg("--config-dir")
        .arg(dir.path())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "attach must exit 0, got {:?}; stderr: {stderr}", output.status);
    assert!(stderr.contains("already running (pid"), "stderr should report the live daemon, got: {stderr}");
}
