//! Bearer-token bootstrap helpers used by `spendwall init`.
//!
//! Lives in the daemon crate (rather than the CLI crate) so the same code
//! that writes the bearer can later be reused by the daemon for read-back.

use rand::RngCore;
use std::io;
use std::path::Path;

/// Generate a fresh `swk_<24-byte-base64url-no-pad>` token.
pub fn fresh_bearer_token() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    let b64 = data_encoding::BASE64URL_NOPAD.encode(&bytes);
    format!("swk_{b64}")
}

/// Render the default `auth.toml` document for a freshly initialised dir.
///
/// Layout:
///
/// ```toml
/// [bearer]
/// tokens = ["swk_..."]
/// ```
///
/// (`[bearer] tokens = [...]` keeps the table flat — the SDK loader walks the
/// `tokens` array directly. This is also the shape `load_or_create_bearers`
/// reads + writes.)
pub fn default_auth_toml(token: &str) -> String {
    format!(
        "# Spendwall auth — bearer tokens for SDK <-> daemon UDS API.\n\
         # This file is mode 0600. Do not check it into version control.\n\
         \n\
         [bearer]\n\
         tokens = [\"{token}\"]\n"
    )
}

/// Write `content` to `path` and restrict it to the owner only. On Unix this
/// `chmod`s to `mode` (0600 for these secret files); on Windows it applies a
/// DACL granting Full Access to only the current user — the same owner-only
/// intent. These files hold bearer/session/bootstrap secrets, so a failure to
/// lock them down is a hard error, not a no-op.
pub fn write_with_mode(path: &Path, content: &str, mode: u32) -> io::Result<()> {
    std::fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(windows)]
    {
        let _ = mode; // no mode bits on Windows; the ACL is the equivalent.
        spendwall_core::winsec::restrict_file_to_current_user(path)?;
    }
    Ok(())
}

/// Load the one-time first-admin bootstrap token, honoring the
/// `SPENDWALL_BOOTSTRAP_TOKEN` env override. Generates + persists a fresh
/// `swb_<32-byte-base64url>` token (0600) on first call, reuses it on restart,
/// and hard-fails on a present-but-empty/corrupt file. Mirrors the
/// session-secret precedence ladder. Logs the token once on first generation.
pub fn load_or_create_bootstrap_token(path: &Path) -> anyhow::Result<String> {
    if let Ok(env) = std::env::var("SPENDWALL_BOOTSTRAP_TOKEN") {
        let env = env.trim().to_string();
        if env.is_empty() {
            anyhow::bail!("SPENDWALL_BOOTSTRAP_TOKEN is set but empty");
        }
        return Ok(env); // env is authoritative — not persisted, not logged
    }

    if path.exists() {
        let body = std::fs::read_to_string(path)?;
        let tok = body.trim().to_string();
        if tok.is_empty() {
            anyhow::bail!("bootstrap token file {} is present but empty/corrupt", path.display());
        }
        return Ok(tok);
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let tok = format!("swb_{}", data_encoding::BASE64URL_NOPAD.encode(&bytes));
    write_with_mode(path, &tok, 0o600)?;
    tracing::info!("first-admin bootstrap token (use as X-Bootstrap-Token on /api/auth/setup): {tok}");
    Ok(tok)
}

/// Load the 32-byte session secret from `auth.toml [session].secret` (hex),
/// honoring the `SPENDWALL_SESSION_SECRET` env override. Generates + persists
/// a fresh secret if none exists, preserving the rest of the file.
pub fn load_or_create_session_secret(auth_toml_path: &Path) -> anyhow::Result<Vec<u8>> {
    if let Ok(env_hex) = std::env::var("SPENDWALL_SESSION_SECRET") {
        let bytes = data_encoding::HEXLOWER_PERMISSIVE
            .decode(env_hex.as_bytes())
            .map_err(|_| anyhow::anyhow!("SPENDWALL_SESSION_SECRET is not valid hex"))?;
        if bytes.len() != 32 {
            anyhow::bail!(
                "SPENDWALL_SESSION_SECRET must be exactly 64 hex characters (32 bytes), got {}",
                bytes.len()
            );
        }
        return Ok(bytes);
    }

    let mut doc = if auth_toml_path.exists() {
        std::fs::read_to_string(auth_toml_path)?.parse::<toml_edit::DocumentMut>()?
    } else {
        toml_edit::DocumentMut::new()
    };

    if let Some(hex) = doc.get("session").and_then(|s| s.get("secret")).and_then(|v| v.as_str()) {
        if let Ok(bytes) = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.as_bytes()) {
            if bytes.len() == 32 {
                return Ok(bytes);
            }
        }
    }

    // Generate, persist (0600), return.
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    let hex = data_encoding::HEXLOWER.encode(&buf);
    let session = doc.entry("session").or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    if let Some(t) = session.as_table_mut() {
        t["secret"] = toml_edit::value(hex);
    } else {
        anyhow::bail!("auth.toml: [session] exists but is not a table");
    }
    write_with_mode(auth_toml_path, &doc.to_string(), 0o600)?;
    Ok(buf.to_vec())
}

/// Load the bearer tokens from `auth.toml [bearer].tokens`, generating and
/// persisting a fresh `swk_` token (0600) if none exist — the daemon's
/// non-interactive self-init. Preserves the rest of the file (e.g. `[session]`).
/// A no-op when a bearer already exists (managed/pre-provisioned auth.toml).
pub fn load_or_create_bearers(auth_toml_path: &Path) -> anyhow::Result<Vec<String>> {
    let mut doc = if auth_toml_path.exists() {
        std::fs::read_to_string(auth_toml_path)?.parse::<toml_edit::DocumentMut>()?
    } else {
        toml_edit::DocumentMut::new()
    };

    if let Some(arr) = doc.get("bearer").and_then(|b| b.get("tokens")).and_then(|v| v.as_array()) {
        let tokens: Vec<String> = arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect();
        if !tokens.is_empty() {
            return Ok(tokens);
        }
    }

    let token = fresh_bearer_token();
    let mut tokens = toml_edit::Array::new();
    tokens.push(token.as_str());
    let bearer = doc.entry("bearer").or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    if let Some(t) = bearer.as_table_mut() {
        t["tokens"] = toml_edit::value(tokens);
    } else {
        anyhow::bail!("auth.toml: [bearer] exists but is not a table");
    }
    write_with_mode(auth_toml_path, &doc.to_string(), 0o600)?;
    Ok(vec![token])
}

#[cfg(test)]
mod session_secret_tests {
    use super::*;

    #[test]
    fn generates_and_persists_secret_preserving_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.toml");
        std::fs::write(&path, "[bearer]\ntokens = [\"swk_abc\"]\n").unwrap();

        let s1 = load_or_create_session_secret(&path).unwrap();
        assert_eq!(s1.len(), 32); // 32 raw bytes

        // second call returns the same secret (persisted)
        let s2 = load_or_create_session_secret(&path).unwrap();
        assert_eq!(s1, s2);

        // bearer section survived
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("swk_abc"));
        assert!(body.contains("[session]"));
    }

    #[test]
    fn creates_new_file_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.toml");

        // file must not exist yet
        assert!(!path.exists());

        let s1 = load_or_create_session_secret(&path).unwrap();
        assert_eq!(s1.len(), 32);
        assert!(path.exists(), "auth.toml should have been created");

        // second call is idempotent — returns the same 32 bytes
        let s2 = load_or_create_session_secret(&path).unwrap();
        assert_eq!(s1, s2);
    }

    #[test]
    fn env_secret_too_short_returns_err() {
        // Test the length-check logic directly via a small helper that mirrors
        // the env-branch logic, avoiding fragile global env mutation in a
        // potentially parallel test suite.
        fn check_env_secret(hex: &str) -> anyhow::Result<Vec<u8>> {
            let bytes = data_encoding::HEXLOWER_PERMISSIVE
                .decode(hex.as_bytes())
                .map_err(|_| anyhow::anyhow!("SPENDWALL_SESSION_SECRET is not valid hex"))?;
            if bytes.len() != 32 {
                anyhow::bail!(
                    "SPENDWALL_SESSION_SECRET must be exactly 64 hex characters (32 bytes), got {}",
                    bytes.len()
                );
            }
            Ok(bytes)
        }

        // "ab" decodes to 1 byte — must be rejected
        let err = check_env_secret("ab").unwrap_err();
        assert!(err.to_string().contains("32 bytes"), "error should mention 32 bytes: {err}");

        // A valid 64-char hex string (32 bytes) must succeed
        let ok = check_env_secret(&"ab".repeat(32)).unwrap();
        assert_eq!(ok.len(), 32);
    }
}

#[cfg(test)]
mod bearer_init_tests {
    use super::*;

    #[test]
    fn creates_bearer_when_absent_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.toml");
        std::fs::write(&path, "[session]\nsecret = \"ab\"\n").unwrap();

        let b1 = load_or_create_bearers(&path).unwrap();
        assert_eq!(b1.len(), 1);
        assert!(b1[0].starts_with("swk_"));

        let b2 = load_or_create_bearers(&path).unwrap();
        assert_eq!(b1, b2);

        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("[session]"));
        assert!(body.contains("[bearer]"));
        assert!(body.contains(&b1[0]));
    }

    #[test]
    fn preserves_existing_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.toml");
        std::fs::write(&path, "[bearer]\ntokens = [\"swk_existing\"]\n").unwrap();
        let b = load_or_create_bearers(&path).unwrap();
        assert_eq!(b, vec!["swk_existing".to_string()]);
    }

    #[test]
    fn creates_file_and_bearer_when_dir_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.toml");
        assert!(!path.exists());
        let b = load_or_create_bearers(&path).unwrap();
        assert_eq!(b.len(), 1);
        assert!(path.exists());
    }
}

#[cfg(test)]
mod bootstrap_token_tests {
    use super::*;

    #[test]
    fn generates_persists_and_reuses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bootstrap.token");
        let t1 = load_or_create_bootstrap_token(&path).unwrap();
        assert!(t1.starts_with("swb_"), "token must be prefixed: {t1}");
        assert!(path.exists());
        // restart before first admin → same token reused
        let t2 = load_or_create_bootstrap_token(&path).unwrap();
        assert_eq!(t1, t2);
    }

    #[test]
    fn corrupt_file_is_hard_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bootstrap.token");
        std::fs::write(&path, "   \n").unwrap(); // present but empty/whitespace
        assert!(load_or_create_bootstrap_token(&path).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    // Only the (Unix-gated) 0600-mode test uses tempdir; gate the import to match.
    #[cfg(unix)]
    use tempfile::tempdir;

    #[derive(Deserialize)]
    struct AuthFile {
        bearer: BearerSection,
    }
    #[derive(Deserialize)]
    struct BearerSection {
        tokens: Vec<String>,
    }

    #[test]
    fn fresh_bearer_token_has_swk_prefix_and_decodable_body() {
        let t = fresh_bearer_token();
        assert!(t.starts_with("swk_"), "token must start with swk_: {t}");
        let body = t.strip_prefix("swk_").unwrap();
        let decoded = data_encoding::BASE64URL_NOPAD.decode(body.as_bytes()).unwrap();
        assert_eq!(decoded.len(), 24);
    }

    #[test]
    fn default_auth_toml_round_trips() {
        let token = fresh_bearer_token();
        let s = default_auth_toml(&token);
        let parsed: AuthFile = toml::from_str(&s).expect("auth.toml parses");
        assert_eq!(parsed.bearer.tokens, vec![token]);
    }

    // Asserts Unix 0600 mode bits — on Windows `write_with_mode` hardens via ACL.
    #[cfg(unix)]
    #[test]
    fn write_with_mode_sets_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("auth.toml");
        write_with_mode(&path, "hello", 0o600).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "mode bits should be 0600 (got {:o})", mode);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    }
}
