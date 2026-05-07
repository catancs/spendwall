//! Peer-process identification for UDS connections.
//!
//! Captured at UDS `accept()` from the kernel's peer-cred mechanisms
//! (`getpeereid` + `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux). Resolved
//! to a stable human label via a curated table plus a user-extensible
//! override file at `~/.spendwall/labels.toml`.
//!
//! `PeerInfo` lives in `core` (a pure-types crate) so it can be referenced
//! from `AuditEvent`, `ScopePredicate`, and the CLI without dragging the
//! syscall-using capture code into every consumer. The actual cred capture
//! lives in `sdk_api::peer_capture`.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What the daemon learned about the process that opened a UDS connection.
///
/// All fields except `pid` are best-effort. `exe_path` requires the calling
/// process to still be alive when the daemon resolves it (race window of
/// microseconds in practice; the path read happens immediately after
/// `accept()`). `app_label` is `None` when no curated entry or override
/// matches — in that case downstream code should display the basename of
/// `exe_path` or a generic placeholder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub pid: i32,
    pub uid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_label: Option<String>,
}

impl PeerInfo {
    /// Returns the most specific identifier we have, in display order:
    /// app label → executable basename → "pid:N".
    pub fn display_id(&self) -> String {
        if let Some(l) = &self.app_label {
            return l.clone();
        }
        if let Some(p) = &self.exe_path {
            if let Some(base) = std::path::Path::new(p).file_name().and_then(|s| s.to_str()) {
                return base.to_string();
            }
        }
        format!("pid:{}", self.pid)
    }
}

/// Curated executable-path → human-label table. Matches are evaluated in
/// order, first hit wins. Patterns are simple substring matches against the
/// full executable path; this keeps the table compact and avoids regex deps.
///
/// Adding a new entry: prefer the most specific path that uniquely
/// identifies the app. `Cursor.app/Contents/MacOS/Cursor` is better than
/// `Cursor` (the latter would also match `cursor` the binary cursor-mover).
const CURATED_LABELS: &[(&str, &str)] = &[
    // IDEs / agent shells
    ("Cursor.app/Contents/MacOS/", "Cursor"),
    ("Claude.app/Contents/MacOS/", "Claude Desktop"),
    ("Visual Studio Code.app/Contents/MacOS/", "VS Code"),
    ("Code Helper.app/Contents/MacOS/", "VS Code"),
    ("/usr/share/code/code", "VS Code"),
    ("Windsurf.app/Contents/MacOS/", "Windsurf"),
    ("Zed.app/Contents/MacOS/", "Zed"),
    ("IntelliJ IDEA.app/Contents/MacOS/", "IntelliJ IDEA"),
    ("PyCharm.app/Contents/MacOS/", "PyCharm"),
    ("WebStorm.app/Contents/MacOS/", "WebStorm"),
    ("RustRover.app/Contents/MacOS/", "RustRover"),
    ("GoLand.app/Contents/MacOS/", "GoLand"),
    // Terminals
    ("iTerm.app/Contents/MacOS/", "iTerm2"),
    ("Terminal.app/Contents/MacOS/", "Apple Terminal"),
    ("Warp.app/Contents/MacOS/", "Warp"),
    ("Ghostty.app/Contents/MacOS/", "Ghostty"),
    ("Alacritty.app/Contents/MacOS/", "Alacritty"),
    ("kitty.app/Contents/MacOS/", "kitty"),
    // Spendwall internals (so self-traffic doesn't surface as "unknown")
    ("/spendwall-mcp", "Spendwall MCP"),
    ("/spendwall-daemon", "Spendwall Daemon"),
    ("/spendwall", "Spendwall CLI"),
    // Common runtimes — last-resort matches that should sit below app paths
    ("/python3", "python3"),
    ("/python", "python"),
    ("/node", "node"),
    ("/bun", "bun"),
    ("/deno", "deno"),
    ("/ruby", "ruby"),
    ("/cargo", "cargo"),
    ("/curl", "curl"),
    ("/zsh", "zsh"),
    ("/bash", "bash"),
    ("/fish", "fish"),
];

/// Resolves an executable path to a human label, consulting user overrides
/// first. Overrides are exact-substring matches like the curated table.
///
/// Returns `None` when no entry matches — caller should fall back to
/// `PeerInfo::display_id`.
pub fn resolve_label(exe_path: &str, overrides: &HashMap<String, String>) -> Option<String> {
    for (k, v) in overrides {
        if exe_path.contains(k.as_str()) {
            return Some(v.clone());
        }
    }
    for (pat, label) in CURATED_LABELS {
        if exe_path.contains(pat) {
            return Some((*label).to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_overrides() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn curated_match_cursor() {
        let exe = "/Applications/Cursor.app/Contents/MacOS/Cursor";
        assert_eq!(resolve_label(exe, &no_overrides()).as_deref(), Some("Cursor"));
    }

    #[test]
    fn curated_match_node() {
        let exe = "/usr/local/bin/node";
        assert_eq!(resolve_label(exe, &no_overrides()).as_deref(), Some("node"));
    }

    #[test]
    fn override_beats_curated() {
        let mut over = HashMap::new();
        over.insert("/node".to_string(), "MCP server (custom)".to_string());
        let exe = "/usr/local/bin/node";
        assert_eq!(resolve_label(exe, &over).as_deref(), Some("MCP server (custom)"));
    }

    #[test]
    fn no_match_returns_none() {
        let exe = "/some/random/binary";
        assert_eq!(resolve_label(exe, &no_overrides()), None);
    }

    #[test]
    fn display_id_prefers_label() {
        let p = PeerInfo {
            pid: 42,
            uid: 501,
            exe_path: Some("/Applications/Cursor.app/Contents/MacOS/Cursor".into()),
            app_label: Some("Cursor".into()),
        };
        assert_eq!(p.display_id(), "Cursor");
    }

    #[test]
    fn display_id_falls_back_to_basename() {
        let p = PeerInfo {
            pid: 42,
            uid: 501,
            exe_path: Some("/usr/local/bin/some-tool".into()),
            app_label: None,
        };
        assert_eq!(p.display_id(), "some-tool");
    }

    #[test]
    fn display_id_falls_back_to_pid_when_path_missing() {
        let p = PeerInfo { pid: 42, uid: 501, exe_path: None, app_label: None };
        assert_eq!(p.display_id(), "pid:42");
    }
}
