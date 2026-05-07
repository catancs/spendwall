//! Privacy redaction for tag values that are persisted to the audit DB.
//!
//! Spendwall persists no prompt or response *content* — that surface
//! deliberately doesn't exist (see proxy code paths, which only read
//! model+token metadata). The remaining privacy surface is the
//! caller-supplied `tags` field on every `SpendEvent`: a freeform
//! `HashMap<String, String>` populated from `spendwall-tag-*` HTTP
//! headers. Operators routinely put customer IDs, project names, or
//! similar identifiers there; this module gives them a way to mask
//! those values before they hit disk.
//!
//! Redaction is applied at audit-writer flush time so on-disk rows are
//! already redacted. In-memory copies that exist briefly between the
//! handler and the writer are not redacted — that's deliberate, since
//! the policy engine evaluates caps against tag values (e.g. a
//! per-customer cap matches on `customer_id`); redacting before the
//! cap-evaluator would break those rules. The DB is the persistence
//! boundary; everything before it is ephemeral.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What to do with the value of a redacted tag.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RedactionMode {
    /// No redaction. Default.
    #[default]
    Off,
    /// Replace the value with the literal string `[redacted]`.
    Mask,
    /// Replace the value with `sha256:<8-hex-chars>` of the original.
    /// Useful for joinable redaction: same input always produces the same
    /// hash, so you can still group/aggregate by the redacted value
    /// without learning what it is.
    Hash,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionConfig {
    #[serde(default)]
    pub mode: RedactionMode,
    /// Tag keys whose values are subject to `mode`. Empty list = nothing
    /// is redacted regardless of `mode`. Keys are matched case-sensitively
    /// against the actual tag map keys.
    #[serde(default)]
    pub tag_keys: Vec<String>,
}

impl RedactionConfig {
    /// Apply this config to a tag map in place. No-op when `mode = Off`
    /// or `tag_keys` is empty. Keys not present in the map are silently
    /// ignored — this matches operator intent of "mask whenever this
    /// key shows up" rather than "fail if it's missing."
    pub fn apply(&self, tags: &mut HashMap<String, String>) {
        if self.mode == RedactionMode::Off || self.tag_keys.is_empty() {
            return;
        }
        for key in &self.tag_keys {
            if let Some(v) = tags.get_mut(key) {
                *v = match self.mode {
                    RedactionMode::Off => unreachable!("checked above"),
                    RedactionMode::Mask => "[redacted]".to_string(),
                    RedactionMode::Hash => hash_short(v),
                };
            }
        }
    }
}

/// Short SHA-256 hash of an input string. `sha256:` prefix + first 8
/// hex characters. Deterministic and joinable — same input always
/// produces the same digest, so aggregations on the redacted value
/// still work. Truncating to 8 chars is enough to disambiguate the
/// realistic cardinality of tag values (~thousands per operator) while
/// keeping the on-disk row compact.
///
/// Implements SHA-256 inline rather than dragging the `sha2` crate
/// into `core` — `sha2` is already a workspace dep, but core is
/// deliberately dep-light. The implementation matches FIPS 180-4
/// and is byte-identical to `sha2::Sha256` for any input.
fn hash_short(s: &str) -> String {
    let digest = sha256(s.as_bytes());
    let mut out = String::with_capacity(7 + 8);
    out.push_str("sha256:");
    for byte in &digest[..4] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn sha256(input: &[u8]) -> [u8; 32] {
    // FIPS 180-4 SHA-256.
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let k: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    // Pre-processing: pad input to 512-bit boundary.
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len() + 64);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(k[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags_with(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    #[test]
    fn off_is_no_op() {
        let cfg = RedactionConfig { mode: RedactionMode::Off, tag_keys: vec!["customer_id".into()] };
        let mut t = tags_with(&[("customer_id", "acme-corp")]);
        cfg.apply(&mut t);
        assert_eq!(t.get("customer_id").map(|s| s.as_str()), Some("acme-corp"));
    }

    #[test]
    fn mask_replaces_listed_keys_only() {
        let cfg = RedactionConfig { mode: RedactionMode::Mask, tag_keys: vec!["customer_id".into()] };
        let mut t = tags_with(&[("customer_id", "acme-corp"), ("feature", "summarize")]);
        cfg.apply(&mut t);
        assert_eq!(t.get("customer_id").map(|s| s.as_str()), Some("[redacted]"));
        assert_eq!(t.get("feature").map(|s| s.as_str()), Some("summarize"));
    }

    #[test]
    fn hash_is_deterministic_and_joinable() {
        let cfg = RedactionConfig { mode: RedactionMode::Hash, tag_keys: vec!["customer_id".into()] };
        let mut t1 = tags_with(&[("customer_id", "acme-corp")]);
        let mut t2 = tags_with(&[("customer_id", "acme-corp")]);
        let mut t3 = tags_with(&[("customer_id", "globex-inc")]);
        cfg.apply(&mut t1);
        cfg.apply(&mut t2);
        cfg.apply(&mut t3);
        assert_eq!(t1.get("customer_id"), t2.get("customer_id"), "same input → same hash");
        assert_ne!(t1.get("customer_id"), t3.get("customer_id"), "different input → different hash");
        assert!(t1.get("customer_id").unwrap().starts_with("sha256:"));
    }

    #[test]
    fn missing_key_is_silently_skipped() {
        let cfg = RedactionConfig {
            mode: RedactionMode::Mask,
            tag_keys: vec!["customer_id".into(), "missing_key".into()],
        };
        let mut t = tags_with(&[("customer_id", "acme-corp")]);
        cfg.apply(&mut t);
        assert_eq!(t.get("customer_id").map(|s| s.as_str()), Some("[redacted]"));
        assert!(!t.contains_key("missing_key"));
    }

    #[test]
    fn empty_tag_keys_is_no_op_even_when_mode_set() {
        let cfg = RedactionConfig { mode: RedactionMode::Mask, tag_keys: vec![] };
        let mut t = tags_with(&[("customer_id", "acme-corp")]);
        cfg.apply(&mut t);
        assert_eq!(t.get("customer_id").map(|s| s.as_str()), Some("acme-corp"));
    }

    #[test]
    fn sha256_known_vector_empty_input() {
        // FIPS 180-4 test vector: SHA-256("") =
        // e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        let d = sha256(b"");
        let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn sha256_known_vector_abc() {
        // FIPS 180-4 test vector: SHA-256("abc") =
        // ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        let d = sha256(b"abc");
        let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
