//! Env/auth.toml discovery for the MCP binary, aligned with the SDK
//! convention. Legacy names are honored first so existing configs keep
//! working:
//!   dir:    `SPENDWALL_DIR` → `~/.spendwall`
//!   socket: `SPENDWALL_UDS_PATH` → `SPENDWALL_SOCKET` → `<dir>/spendwall.sock`
//!   token:  `SPENDWALL_BEARER` → `SPENDWALL_TOKEN` → `<dir>/auth.toml`

use std::path::{Path, PathBuf};

pub fn resolve_dir() -> PathBuf {
    let raw = std::env::var("SPENDWALL_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "~/.spendwall".to_string());
    PathBuf::from(shellexpand::tilde(&raw).into_owned())
}

pub fn resolve_socket() -> PathBuf {
    for var in ["SPENDWALL_UDS_PATH", "SPENDWALL_SOCKET"] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() {
                return PathBuf::from(shellexpand::tilde(v).into_owned());
            }
        }
    }
    resolve_dir().join("spendwall.sock")
}

pub fn resolve_token() -> Option<String> {
    for var in ["SPENDWALL_BEARER", "SPENDWALL_TOKEN"] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    token_from_auth_toml(&resolve_dir().join("auth.toml"))
}

/// First `[bearer] tokens` entry; any read/parse failure → None (a config
/// file must never crash MCP startup — the caller produces the guidance).
/// Unexpected failures (unreadable or unparsable file) emit a `warn` trace
/// to stderr so they are distinguishable from a simply missing file.
pub fn token_from_auth_toml(path: &Path) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct AuthToml {
        bearer: Option<Bearer>,
    }
    #[derive(serde::Deserialize)]
    struct Bearer {
        tokens: Vec<String>,
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "auth.toml exists but could not be read; ignoring it");
            return None;
        }
    };
    let parsed: AuthToml = match toml::from_str(&text) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "auth.toml exists but failed to parse; ignoring it");
            return None;
        }
    };
    parsed.bearer?.tokens.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_first_bearer_token() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("auth.toml");
        std::fs::write(&p, "[bearer]\ntokens = [\"swk_a\", \"swk_b\"]\n\n[session]\nsecret = \"x\"\n")
            .unwrap();
        assert_eq!(token_from_auth_toml(&p), Some("swk_a".to_string()));
    }

    #[test]
    fn none_on_missing_or_malformed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(token_from_auth_toml(&dir.path().join("nope.toml")), None);
        let p = dir.path().join("auth.toml");
        std::fs::write(&p, "not toml at all }{").unwrap();
        assert_eq!(token_from_auth_toml(&p), None);
    }

    #[test]
    fn none_when_bearer_section_lacks_tokens_key() {
        // The daemon's strict parser rejects this; here a missing `tokens`
        // key is a parse error that intentionally degrades to None.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("auth.toml");
        std::fs::write(&p, "[bearer]\n").unwrap();
        assert_eq!(token_from_auth_toml(&p), None);
    }

    #[test]
    fn none_on_empty_tokens_array() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("auth.toml");
        std::fs::write(&p, "[bearer]\ntokens = []\n").unwrap();
        assert_eq!(token_from_auth_toml(&p), None);
    }
}
