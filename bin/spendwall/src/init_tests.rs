use crate::commands;
use tempfile::tempdir;

#[test]
fn init_creates_expected_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    commands::init(&path).unwrap();

    for f in ["config.toml", "caps.toml", "agents.toml", "alerts.toml", "auth.toml"] {
        assert!(dir.path().join(f).exists(), "missing {f}");
    }
}

#[test]
fn init_does_not_clobber_existing_config() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    std::fs::write(dir.path().join("config.toml"), "# user-edited").unwrap();
    commands::init(&path).unwrap();
    let s = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert_eq!(s, "# user-edited");
}
