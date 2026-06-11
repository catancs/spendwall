//! One-time first-admin bootstrap token. Held in memory (cleared on consume)
//! plus an optional 0600 file deleted on consume. Verification is constant-time.

use parking_lot::Mutex;
use std::path::PathBuf;
use subtle::ConstantTimeEq;

pub struct BootstrapToken {
    /// `None` once consumed (or never configured).
    inner: Mutex<Option<String>>,
    /// File to delete on consume (None in tests / loopback-only deployments).
    path: Option<PathBuf>,
}

impl BootstrapToken {
    pub fn new(token: Option<String>, path: Option<PathBuf>) -> Self {
        Self { inner: Mutex::new(token), path }
    }

    /// Constant-time compare of the presented token against the active one.
    /// Returns false if no token is configured/active or none was presented.
    pub fn verify(&self, presented: Option<&str>) -> bool {
        let guard = self.inner.lock();
        let (Some(expected), Some(presented)) = (guard.as_deref(), presented) else {
            return false;
        };
        presented.as_bytes().ct_eq(expected.as_bytes()).into()
    }

    /// Burn the token: clear memory and best-effort delete the file.
    pub fn consume(&self) {
        *self.inner.lock() = None;
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_then_consume() {
        let b = BootstrapToken::new(Some("swb_secret".into()), None);
        assert!(!b.verify(None));
        assert!(!b.verify(Some("wrong")));
        assert!(b.verify(Some("swb_secret")));
        b.consume();
        assert!(!b.verify(Some("swb_secret"))); // burned
    }

    #[test]
    fn absent_token_never_verifies() {
        let b = BootstrapToken::new(None, None);
        assert!(!b.verify(Some("anything")));
        assert!(!b.verify(None));
    }

    #[test]
    fn consume_deletes_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bootstrap.token");
        std::fs::write(&path, "swb_x").unwrap();
        let b = BootstrapToken::new(Some("swb_x".into()), Some(path.clone()));
        b.consume();
        assert!(!path.exists());
    }
}
