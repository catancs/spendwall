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
async fn pricing_watcher_swaps_handle_on_file_change() {
    use crate::pricing_handle::PricingHandle;
    use crate::schema::PricingTable;
    use crate::watcher::PricingWatcher;

    let dir = tempdir().unwrap();
    let path = dir.path().join("pricing.toml");
    atomic_write(
        &path,
        br#"[[model]]
provider = "openai"
name = "gpt-4o"
input_cents_per_1m = 100
output_cents_per_1m = 200
"#,
    )
    .unwrap();

    let initial = PricingTable::load_from_path(&path).unwrap();
    let handle = PricingHandle::new(initial);
    let _w = PricingWatcher::start(path.clone(), handle.clone()).unwrap();

    let v1 = handle.snapshot();
    assert_eq!(v1.lookup("openai", "gpt-4o").unwrap().input_cents_per_1m, 100);

    // Modify on disk.
    atomic_write(
        &path,
        br#"[[model]]
provider = "openai"
name = "gpt-4o"
input_cents_per_1m = 999
output_cents_per_1m = 1999
"#,
    )
    .unwrap();

    // Wait up to ~5s for the debounced reload.
    for _ in 0..50 {
        let v = handle.snapshot();
        if v.lookup("openai", "gpt-4o").map(|p| p.input_cents_per_1m) == Some(999) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("pricing handle never swapped to new value");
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
