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

#[test]
fn doctor_report_includes_proxy_and_uds_status() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();
    let report = commands::doctor_inner(&path).unwrap();
    // Doctor runs offline (daemon not started), so both should be reported but
    // not online. We just assert the sections exist.
    assert!(report.contains("## proxy"), "report missing proxy section:\n{report}");
    assert!(report.contains("## sdk_uds"), "report missing sdk_uds section:\n{report}");
    // Proxy port is the configured one (default 4748). Format may vary.
    assert!(report.contains("4748"), "report missing default proxy port:\n{report}");
}

#[test]
fn doctor_report_flags_auth_toml_0600_mode() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();
    let report = commands::doctor_inner(&path).unwrap();
    assert!(report.contains("auth.toml mode: 0600"), "doctor must report 0600 mode for auth.toml:\n{report}");
}

#[test]
fn doctor_skips_health_probe_when_socket_missing() {
    // When the socket isn't there, doctor reports the offline state and
    // doesn't attempt the /v1/health probe — we don't want the offline
    // case to look like a probe failure.
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();
    let report = commands::doctor_inner(&path).unwrap();
    assert!(report.contains("offline (socket missing)"), "report missing socket-offline line:\n{report}");
    assert!(
        !report.contains("## /v1/health"),
        "/v1/health section should be omitted when socket missing:\n{report}"
    );
}
