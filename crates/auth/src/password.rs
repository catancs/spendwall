//! Password hashing. bcrypt cost 12 per design A6.

use std::sync::OnceLock;

const COST: u32 = 12;

/// Hash a plaintext password. Returns the bcrypt PHC string.
pub fn hash(password: &str) -> anyhow::Result<String> {
    Ok(bcrypt::hash(password, COST)?)
}

/// Constant-time-ish verify (bcrypt compares the full hash internally).
/// Returns false on any error so a malformed stored hash can't authenticate.
pub fn verify(password: &str, hash: &str) -> bool {
    bcrypt::verify(password, hash).unwrap_or(false)
}

/// A fixed, real bcrypt hash used to spend ~equal time when a username is
/// unknown, so login latency does not reveal account existence. Computed once.
pub fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        bcrypt::hash("timing-equalization-placeholder", COST)
            .expect("bcrypt of a static string cannot fail")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify_roundtrip() {
        let h = hash("correct horse battery staple").unwrap();
        assert!(verify("correct horse battery staple", &h));
        assert!(!verify("wrong password", &h));
    }

    #[test]
    fn dummy_hash_is_valid_bcrypt_and_never_matches() {
        // The dummy must be a real bcrypt hash so verify spends realistic
        // time, but no real password should ever verify against it.
        let d = dummy_hash();
        assert!(d.starts_with("$2"));
        assert!(!verify("anything", d));
    }
}
