//! Tests for `config_write` — format-preserving atomic edits.
//!
//! Convention mirrors `watcher_tests.rs`: tempdir, write fixture with
//! `atomic_write`, call the function under test, assert invariants.

use crate::config_write::{set_alerts, set_labels, ConfigWriteError};
use crate::paths::atomic_write;
use crate::schema::{AlertsConfig, Config, EmailAlertConfig};
use std::collections::BTreeMap;
use tempfile::tempdir;

// ── helpers ──────────────────────────────────────────────────────────────────

/// Build a valid config.toml fixture with an operator header comment.
fn write_config_fixture(path: &std::path::Path) {
    let rendered = toml::to_string(&Config::default()).unwrap();
    let with_header = format!("# operator notes\n{rendered}");
    atomic_write(path, with_header.as_bytes()).unwrap();
}

/// Check that no temp files were left behind in the directory.
fn assert_no_tmp_files(dir: &std::path::Path) {
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with(".tmp-") || s.ends_with(".tmp")
        })
        .collect();
    assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
}

// ── set_alerts tests ──────────────────────────────────────────────────────────

#[test]
fn set_alerts_updates_slack_webhook() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let alerts = AlertsConfig {
        slack_webhook: Some("https://hooks.slack.com/test/abc123".to_string()),
        email: None,
        ..Default::default()
    };
    set_alerts(&path, &alerts).unwrap();

    let cfg = Config::load_from_path(&path).unwrap();
    assert_eq!(cfg.alerts.slack_webhook.as_deref(), Some("https://hooks.slack.com/test/abc123"));
}

#[test]
fn set_alerts_roundtrips_webhook_url_and_headers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let mut headers = std::collections::HashMap::new();
    headers.insert("Authorization".to_string(), "Bearer tok".to_string());
    let alerts = AlertsConfig {
        webhook_url: Some("https://example.test/hook".into()),
        webhook_headers: Some(headers),
        ..Default::default()
    };
    set_alerts(&path, &alerts).unwrap();

    let cfg = Config::load_from_path(&path).unwrap();
    assert_eq!(cfg.alerts.webhook_url.as_deref(), Some("https://example.test/hook"));
    assert_eq!(
        cfg.alerts.webhook_headers.as_ref().and_then(|h| h.get("Authorization")).map(String::as_str),
        Some("Bearer tok")
    );
}

#[test]
fn set_alerts_preserves_header_comment() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let alerts = AlertsConfig {
        slack_webhook: Some("https://hooks.slack.com/x".into()),
        email: None,
        ..Default::default()
    };
    set_alerts(&path, &alerts).unwrap();

    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(
        contents.starts_with("# operator notes"),
        "header comment was not preserved; contents start: {:?}",
        &contents[..60.min(contents.len())]
    );
}

#[test]
fn set_alerts_load_from_path_reflects_new_value() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let alerts = AlertsConfig {
        slack_webhook: Some("https://hooks.slack.com/reloaded".into()),
        email: None,
        ..Default::default()
    };
    set_alerts(&path, &alerts).unwrap();

    // Re-load from disk and verify the live value matches.
    let cfg = Config::load_from_path(&path).unwrap();
    assert_eq!(cfg.alerts.slack_webhook.as_deref(), Some("https://hooks.slack.com/reloaded"));
}

#[test]
fn set_alerts_leaves_no_tmp_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let alerts = AlertsConfig { slack_webhook: None, email: None, ..Default::default() };
    set_alerts(&path, &alerts).unwrap();

    assert_no_tmp_files(dir.path());
}

#[test]
fn set_alerts_with_email_roundtrips() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_config_fixture(&path);

    let alerts = AlertsConfig {
        slack_webhook: None,
        email: Some(EmailAlertConfig {
            from: "from@example.com".into(),
            to: vec!["to@example.com".into()],
            smtp_host: "smtp.example.com".into(),
            smtp_port: 587,
            smtp_user: Some("user".into()),
            smtp_pass: None,
        }),
        ..Default::default()
    };
    set_alerts(&path, &alerts).unwrap();

    let cfg = Config::load_from_path(&path).unwrap();
    let email = cfg.alerts.email.unwrap();
    assert_eq!(email.from, "from@example.com");
    assert_eq!(email.to, vec!["to@example.com"]);
    assert_eq!(email.smtp_port, 587);
}

/// An edit that would make the config invalid must NOT write anything.
#[test]
fn set_alerts_invalid_config_is_rejected() {
    // We can't easily make AlertsConfig itself trigger an invalid Config through
    // the alerts field alone (alerts has #[serde(default)]), so we test the
    // guard indirectly: write a config.toml with panel.port = 0, which is
    // invalid. Then call set_alerts. The commit() step will reparse the whole
    // Config and fail validation.
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");

    // Write an intentionally broken config (port 0 is rejected by Config::validate).
    let mut broken = Config::default();
    broken.listeners.panel.port = 0;
    // Bypass validate() and write the raw TOML directly.
    let broken_toml = format!("# header\n{}", toml::to_string(&broken).unwrap());
    atomic_write(&path, broken_toml.as_bytes()).unwrap();
    let original_content = std::fs::read_to_string(&path).unwrap();

    let alerts = AlertsConfig {
        slack_webhook: Some("https://hooks.slack.com/x".into()),
        email: None,
        ..Default::default()
    };
    let result = set_alerts(&path, &alerts);

    assert!(matches!(result, Err(ConfigWriteError::Invalid(_))), "expected Invalid, got {result:?}");
    // File must be unchanged.
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(original_content, after, "file was modified despite invalid config");
}

// ── set_labels tests ──────────────────────────────────────────────────────────

#[test]
fn set_labels_writes_flat_table() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");

    let mut labels = BTreeMap::new();
    labels.insert("/usr/local/bin/foo".to_string(), "Foo".to_string());
    labels.insert("node-mcp".to_string(), "MCP server".to_string());

    set_labels(&path, &labels).unwrap();

    let content = std::fs::read_to_string(&path).unwrap();
    // Keys with slashes must be quoted; bare-key-compatible names like
    // `node-mcp` (hyphens are valid in TOML bare keys) may be unquoted.
    assert!(content.contains("\"/usr/local/bin/foo\""), "path key missing");
    assert!(content.contains("\"Foo\""), "Foo value missing");
    // Accept either bare or quoted form — both are valid TOML.
    assert!(content.contains("node-mcp"), "node-mcp key missing; content: {content:?}");
}

#[test]
fn set_labels_header_comment_preserved() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");

    // Write an initial labels.toml with a header comment.
    let initial = "# label overrides\n\"/usr/bin/old\" = \"Old\"\n";
    atomic_write(&path, initial.as_bytes()).unwrap();

    let mut labels = BTreeMap::new();
    labels.insert("/usr/bin/new".to_string(), "New".to_string());
    set_labels(&path, &labels).unwrap();

    let content = std::fs::read_to_string(&path).unwrap();
    assert!(
        content.starts_with("# label overrides"),
        "header comment was not preserved; got: {:?}",
        &content[..60.min(content.len())]
    );
}

#[test]
fn set_labels_load_from_path_reflects_new_value() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");

    let mut labels = BTreeMap::new();
    labels.insert("myapp".to_string(), "My App".to_string());
    set_labels(&path, &labels).unwrap();

    // Reload the file and parse as a flat BTreeMap.
    let content = std::fs::read_to_string(&path).unwrap();
    let reloaded: BTreeMap<String, String> = toml::from_str(&content).unwrap();
    assert_eq!(reloaded.get("myapp").map(String::as_str), Some("My App"));
}

#[test]
fn set_labels_leaves_no_tmp_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");

    let mut labels = BTreeMap::new();
    labels.insert("key".to_string(), "val".to_string());
    set_labels(&path, &labels).unwrap();

    assert_no_tmp_files(dir.path());
}

#[test]
fn set_labels_creates_file_when_missing() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");
    // No pre-existing file.

    let mut labels = BTreeMap::new();
    labels.insert("agent".to_string(), "Agent X".to_string());
    set_labels(&path, &labels).unwrap();

    assert!(path.exists());
    let content = std::fs::read_to_string(&path).unwrap();
    let reloaded: BTreeMap<String, String> = toml::from_str(&content).unwrap();
    assert_eq!(reloaded.get("agent").map(String::as_str), Some("Agent X"));
}

/// set_labels discards a malformed existing body and writes valid new content.
#[test]
fn set_labels_overwrites_broken_file_with_valid_content() {
    // Write a broken labels.toml (non-string value) to verify that set_labels
    // replaces the whole doc body. Since only leading comments are preserved,
    // a malformed file is completely discarded and replaced with valid content.
    let dir = tempdir().unwrap();
    let path = dir.path().join("labels.toml");

    // Write something that is not a flat string table.
    let broken = "\"key\" = 42\n"; // value is integer, not string
    atomic_write(&path, broken.as_bytes()).unwrap();

    let mut labels = BTreeMap::new();
    labels.insert("new-key".to_string(), "new-val".to_string());

    // set_labels replaces the whole doc body, so the broken file is discarded.
    // Only the preserved header comments carry over; the body is fully replaced
    // with the new, always-valid labels.
    set_labels(&path, &labels).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let reloaded: BTreeMap<String, String> = toml::from_str(&content).unwrap();
    assert_eq!(reloaded.get("new-key").map(String::as_str), Some("new-val"));
}
