//! Mutating writes to `caps.toml`, used by the panel routes and the CLI.
//!
//! Format-preserving (keeps operator comments) via `toml_edit`, validated
//! through [`CapsFile`], and written atomically (temp + rename) so the
//! `caps_watcher` never observes a half-written file.

use crate::caps_file::CapsFile;
use crate::types::Cap;
use std::path::Path;
use thiserror::Error;
use toml_edit::DocumentMut;

#[derive(Debug, Error)]
pub enum CapsWriteError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse: {0}")]
    Parse(#[from] toml_edit::TomlError),
    #[error("serialize: {0}")]
    Ser(#[from] toml::ser::Error),
    #[error("invalid caps after edit: {0}")]
    Invalid(String),
}

fn load_doc(path: &Path) -> Result<DocumentMut, CapsWriteError> {
    if !path.exists() {
        return Ok(DocumentMut::new());
    }
    Ok(std::fs::read_to_string(path)?.parse::<DocumentMut>()?)
}

/// Render a single `Cap` to a `toml_edit::Table` by round-tripping through the
/// `toml` serializer (reuses Period humantime + Action snake_case encodings).
fn cap_table(cap: &Cap) -> Result<toml_edit::Table, CapsWriteError> {
    let doc = toml::to_string(cap)?.parse::<DocumentMut>()?;
    let mut table = doc.as_table().clone();
    // `scope` serializes as a sub-table; left as a header it renders as
    // `[cap.scope]`, which collides across multiple `[[cap]]` entries. Force it
    // to an inline table (`scope = { ... }`) so it stays inside its `[[cap]]`.
    if let Some(scope) = table.get("scope").and_then(|i| i.as_table()).cloned() {
        table["scope"] = toml_edit::value(scope.into_inline_table());
    }
    Ok(table)
}

/// Validate the rendered document by reparsing through `CapsFile`, then write
/// atomically (temp sibling + rename). Never leaves a file that fails to reload.
fn commit(path: &Path, doc: &DocumentMut) -> Result<(), CapsWriteError> {
    let rendered = doc.to_string();
    let parsed: CapsFile = toml::from_str(&rendered).map_err(|e| CapsWriteError::Invalid(e.to_string()))?;
    parsed.validate().map_err(|e| CapsWriteError::Invalid(e.to_string()))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, rendered.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Insert `cap`, or replace the existing `[[cap]]` with the same id.
pub fn upsert_cap(path: &Path, cap: &Cap) -> Result<(), CapsWriteError> {
    let mut doc = load_doc(path)?;
    let arr = doc
        .entry("cap")
        .or_insert(toml_edit::Item::ArrayOfTables(Default::default()))
        .as_array_of_tables_mut()
        .ok_or_else(|| CapsWriteError::Invalid("`cap` is not an array of tables".into()))?;
    let table = cap_table(cap)?;
    let id = cap.id.as_str();
    let existing = arr.iter().position(|t| t.get("id").and_then(|v| v.as_str()) == Some(id));
    match existing {
        Some(i) => *arr.get_mut(i).expect("index just found") = table,
        None => arr.push(table),
    }
    commit(path, &doc)
}

/// Remove the `[[cap]]` with the given id (no-op if absent).
pub fn remove_cap(path: &Path, id: &str) -> Result<(), CapsWriteError> {
    let mut doc = load_doc(path)?;
    if let Some(arr) = doc.get_mut("cap").and_then(|i| i.as_array_of_tables_mut()) {
        arr.retain(|t| t.get("id").and_then(|v| v.as_str()) != Some(id));
    }
    commit(path, &doc)
}
