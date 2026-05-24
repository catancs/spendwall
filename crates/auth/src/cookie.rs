//! Cookie value = `<session_id>.<hmac-sha256(secret, id) hex>`. Gives
//! tamper-evidence; rotating the secret invalidates all cookies (spec §4.2).

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn mac(id: &str, secret: &[u8]) -> String {
    let mut m = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    m.update(id.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// Produce the signed cookie value for a session id.
pub fn sign(id: &str, secret: &[u8]) -> String {
    format!("{id}.{}", mac(id, secret))
}

/// Verify a signed cookie value; returns the session id on success.
/// Uses HMAC's constant-time `verify_slice` to avoid a signature timing oracle.
pub fn verify(value: &str, secret: &[u8]) -> Option<String> {
    let (id, sig_hex) = value.split_once('.')?;
    let sig = hex::decode(sig_hex).ok()?;
    let mut m = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    m.update(id.as_bytes());
    m.verify_slice(&sig).ok()?;
    Some(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_then_verify_roundtrips() {
        let secret = [7u8; 32];
        let signed = sign("abc123", &secret);
        assert!(signed.starts_with("abc123."));
        assert_eq!(verify(&signed, &secret).as_deref(), Some("abc123"));
    }

    #[test]
    fn tampered_or_wrong_secret_rejected() {
        let secret = [7u8; 32];
        let signed = sign("abc123", &secret);
        // wrong secret
        assert!(verify(&signed, &[8u8; 32]).is_none());
        // tampered id
        let tampered = signed.replacen("abc123", "abc124", 1);
        assert!(verify(&tampered, &secret).is_none());
        // malformed (no dot)
        assert!(verify("no-signature", &secret).is_none());
    }
}
