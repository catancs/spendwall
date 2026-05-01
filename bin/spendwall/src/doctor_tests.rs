use crate::commands;
use tempfile::tempdir;

#[test]
fn doctor_reports_missing_config() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let report = commands::doctor_inner(&path).unwrap();
    assert!(report.contains("config.toml: missing"));
}

#[test]
fn doctor_reports_present_config() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();
    let report = commands::doctor_inner(&path).unwrap();
    assert!(report.contains("config.toml: ok"));
    assert!(report.contains("daemon: offline"));
}
