//! Mutating writes to `config.toml` and `labels.toml`, used by panel routes.
//!
//! Format-preserving (keeps operator comments) via `toml_edit`, validated
//! through [`Config`] / `BTreeMap<String,String>`, and written atomically via
//! [`crate::paths::atomic_write`] so watchers never observe a half-written file.

use crate::paths::atomic_write;
use crate::schema::{AlertsConfig, Config};
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;
use toml_edit::DocumentMut;

#[derive(Debug, Error)]
pub enum ConfigWriteError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse: {0}")]
    Parse(#[from] toml_edit::TomlError),
    #[error("serialize: {0}")]
    Ser(#[from] toml::ser::Error),
    #[error("invalid config after edit: {0}")]
    Invalid(String),
}

// ── internal helpers ──────────────────────────────────────────────────────────

/// Load `path` into a `DocumentMut`, preserving comments and whitespace.
/// Returns an empty document if the file does not yet exist.
fn load_doc(path: &Path) -> Result<DocumentMut, ConfigWriteError> {
    if !path.exists() {
        return Ok(DocumentMut::new());
    }
    Ok(std::fs::read_to_string(path)?.parse::<DocumentMut>()?)
}

/// Validate `rendered` by re-parsing through `Config`, then write atomically.
/// Never writes a file whose re-load would fail.
fn commit_config(path: &Path, doc: &DocumentMut) -> Result<(), ConfigWriteError> {
    let rendered = doc.to_string();
    // Validate: reparse the whole Config (mirrors caps_write::commit).
    let parsed: Config = toml::from_str(&rendered).map_err(|e| ConfigWriteError::Invalid(e.to_string()))?;
    parsed.validate().map_err(|e| ConfigWriteError::Invalid(e.to_string()))?;
    atomic_write(path, rendered.as_bytes())?;
    Ok(())
}

/// Validate `rendered` by re-parsing as a flat `BTreeMap<String,String>`, then
/// write atomically.  Labels.toml is a standalone file; it does not go through
/// `Config`.
fn commit_labels(path: &Path, rendered: &str) -> Result<(), ConfigWriteError> {
    // Validate the rendered string is a well-formed flat string table.
    toml::from_str::<BTreeMap<String, String>>(rendered)
        .map_err(|e| ConfigWriteError::Invalid(e.to_string()))?;
    // Atomic + untouched-on-failure is guaranteed by crate::paths::atomic_write
    // (temp+rename), covered by paths_tests — no separate failure-path test here.
    atomic_write(path, rendered.as_bytes())?;
    Ok(())
}

/// Extract leading comment lines from an existing file (lines starting with `#`).
/// Stops at the first non-comment, non-blank line (or EOF).  Returns an empty
/// string if the file does not exist.
fn extract_leading_comments(path: &Path) -> std::io::Result<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    let content = std::fs::read_to_string(path)?;
    let mut header = String::new();
    for line in content.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            header.push_str(line);
            header.push('\n');
        } else {
            break;
        }
    }
    Ok(header)
}

// ── public API ────────────────────────────────────────────────────────────────

/// Update the `[alerts]` block in `config.toml`.
///
/// The rest of the file (all other sections and any operator comments) is
/// preserved verbatim.  If the rendered document would fail `Config::validate`
/// the function returns `Err(ConfigWriteError::Invalid(…))` without touching
/// the file.
pub fn set_alerts(path: &Path, alerts: &AlertsConfig) -> Result<(), ConfigWriteError> {
    let mut doc = load_doc(path)?;

    // Render the typed value via `toml::to_string`, then parse it back into a
    // `toml_edit::Item` so we can splice it into the existing document while
    // keeping the rest of the file intact.  This is the same `cap_table` trick
    // used in `caps_write`.
    let alerts_toml = toml::to_string(alerts)?;
    let alerts_doc: DocumentMut = alerts_toml.parse::<DocumentMut>()?;

    // Splice: replace (or insert) the `[alerts]` section.
    // Convert the top-level table to an inline-or-standard table item.
    let alerts_item = toml_edit::Item::Table(alerts_doc.as_table().clone());
    doc["alerts"] = alerts_item;

    commit_config(path, &doc)
}

/// Replace `labels.toml` with the given exec-substring → label map.
///
/// The file is written atomically.  If the file already exists its
/// top-of-file comments are preserved; only the key/value pairs are
/// replaced.
pub fn set_labels(path: &Path, labels: &BTreeMap<String, String>) -> Result<(), ConfigWriteError> {
    // Preserve any leading comment block from the existing file.
    let header = extract_leading_comments(path)?;

    // Render the map via `toml::to_string` so serde handles key quoting
    // correctly (bare keys, quoted keys with slashes/spaces, etc.).
    let body = toml::to_string(labels)?;

    // Safe to concat: toml::to_string escapes all keys/values and TOML basic strings
    // cannot contain literal newlines, so neither a key nor a value can break out past
    // the header boundary.
    let rendered = format!("{header}{body}");
    commit_labels(path, &rendered)
}
