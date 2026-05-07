use crate::types::Cap;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// On-disk shape of `caps.toml`. The file is a TOML document with a single
/// `[[cap]]` array-of-tables. Each entry deserializes into [`Cap`] verbatim
/// — no field renames — so operators write the same shape they see in panel
/// snapshots and audit traces.
///
/// Empty file (or file missing on disk) yields an empty `caps` vector and is
/// not an error: a freshly-`init`-ed Spendwall starts with zero caps and is
/// expected to do so.
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct CapsFile {
    #[serde(default, rename = "cap")]
    pub caps: Vec<Cap>,
}

#[derive(Debug, Error)]
pub enum CapsFileError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("duplicate cap id: {0}")]
    DuplicateId(String),
}

impl CapsFile {
    /// Read and parse `caps.toml`. Missing file is treated as an empty
    /// document — that mirrors the `pricing.toml` watcher's tolerance and
    /// avoids forcing operators to create an empty file just to start the
    /// daemon. A file that exists but fails to parse is an error: silent
    /// recovery would be a footgun (operator thinks their cap is enforced).
    pub fn load_from_path(path: &Path) -> Result<Self, CapsFileError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let s = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&s)?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Reject duplicate cap ids — counters are keyed on `CapId`, so two caps
    /// with the same id would silently collide in the running totals. Better
    /// to fail loudly at load time.
    pub fn validate(&self) -> Result<(), CapsFileError> {
        let mut seen = std::collections::HashSet::new();
        for cap in &self.caps {
            if !seen.insert(cap.id.as_str()) {
                return Err(CapsFileError::DuplicateId(cap.id.as_str().to_string()));
            }
        }
        Ok(())
    }
}
