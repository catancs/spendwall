use super::handle::*;
use crate::schema::Config;

#[test]
fn handle_load_returns_snapshot() {
    let h = ConfigHandle::new(Config::default());
    let snap = h.load();
    assert_eq!(snap.listeners.panel.port, 4747);
}

#[test]
fn handle_swap_replaces_atomically() {
    let h = ConfigHandle::new(Config::default());
    let mut new_cfg = Config::default();
    new_cfg.listeners.panel.port = 9999;
    h.swap(new_cfg);
    assert_eq!(h.load().listeners.panel.port, 9999);
}

#[test]
fn handle_clone_shares_state() {
    let h1 = ConfigHandle::new(Config::default());
    let h2 = h1.clone();
    let mut new_cfg = Config::default();
    new_cfg.listeners.panel.port = 5555;
    h1.swap(new_cfg);
    assert_eq!(h2.load().listeners.panel.port, 5555);
}
