use super::*;
use crate::paths::atomic_write;
use crate::Config;
use std::time::Duration;
use tempfile::tempdir;

#[tokio::test(flavor = "multi_thread")]
async fn watcher_swaps_handle_on_file_change() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let initial = toml::to_string(&Config::default()).unwrap();
    atomic_write(&path, initial.as_bytes()).unwrap();

    let handle = ConfigHandle::new(Config::load_from_path(&path).unwrap());
    let _watcher = ConfigWatcher::start(path.clone(), handle.clone()).unwrap();

    // Write a new config with a different port
    let mut new_cfg = Config::default();
    new_cfg.listeners.panel.port = 6666;
    atomic_write(&path, toml::to_string(&new_cfg).unwrap().as_bytes()).unwrap();

    // Wait up to 3s for the debounced reload
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if handle.load().listeners.panel.port == 6666 {
            return;
        }
    }
    panic!("watcher did not reload within 3s");
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_keeps_last_good_on_invalid_change() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");
    atomic_write(&path, toml::to_string(&Config::default()).unwrap().as_bytes()).unwrap();

    let handle = ConfigHandle::new(Config::load_from_path(&path).unwrap());
    let _watcher = ConfigWatcher::start(path.clone(), handle.clone()).unwrap();

    atomic_write(&path, b"this is not valid toml &&&").unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(handle.load().listeners.panel.port, 4747); // unchanged
}
