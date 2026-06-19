//! Mutating writes to `auth.toml`'s `[[key]]` tables, used by the panel routes
//! and the CLI.
//!
//! Format-preserving (keeps operator comments and the legacy `[bearer]` table)
//! via `toml_edit`, validated by reloading through [`KeyStore`], and written
//! atomically (temp + rename) so the `AuthWatcher` never observes a half-written
//! file. Mirrors `spendwall_policy::caps_write`.

use crate::keys::{KeyRecord, KeyStore};
use chrono::{DateTime, Utc};
use std::path::Path;
use thiserror::Error;
use toml_edit::DocumentMut;

#[derive(Debug, Error)]
pub enum KeyWriteError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse: {0}")]
    Parse(#[from] toml_edit::TomlError),
    #[error("serialize: {0}")]
    Ser(#[from] toml::ser::Error),
    #[error("invalid keys after edit: {0}")]
    Invalid(String),
    #[error("no such key: {0}")]
    NotFound(String),
}

fn load_doc(path: &Path) -> Result<DocumentMut, KeyWriteError> {
    if !path.exists() {
        return Ok(DocumentMut::new());
    }
    Ok(std::fs::read_to_string(path)?.parse::<DocumentMut>()?)
}

/// Render a `KeyRecord` to a `toml_edit::Table`, round-tripping through the toml
/// serializer then forcing the nested `scope`/`budget` to inline tables so they
/// stay inside their `[[key]]` element (mirrors `caps_write::cap_table`).
fn key_table(key: &KeyRecord) -> Result<toml_edit::Table, KeyWriteError> {
    let doc = toml::to_string(key)?.parse::<DocumentMut>()?;
    let mut table = doc.as_table().clone();
    for sub in ["scope", "budget"] {
        if let Some(t) = table.get(sub).and_then(|i| i.as_table()).cloned() {
            table[sub] = toml_edit::value(t.into_inline_table());
        }
    }
    Ok(table)
}

/// Validate by reloading through `KeyStore` (rejects duplicate ids etc.), then
/// write atomically. Never leaves a file that fails to reload.
fn commit(path: &Path, doc: &DocumentMut) -> Result<(), KeyWriteError> {
    let rendered = doc.to_string();
    KeyStore::from_toml_str(&rendered).map_err(|e| KeyWriteError::Invalid(e.to_string()))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, rendered.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Insert `key`, or replace the existing `[[key]]` with the same id. Preserves
/// the legacy `[bearer]` table and operator comments elsewhere in the file.
pub fn upsert_key(path: &Path, key: &KeyRecord) -> Result<(), KeyWriteError> {
    let mut doc = load_doc(path)?;
    let arr = doc
        .entry("key")
        .or_insert(toml_edit::Item::ArrayOfTables(Default::default()))
        .as_array_of_tables_mut()
        .ok_or_else(|| KeyWriteError::Invalid("`key` is not an array of tables".into()))?;
    let table = key_table(key)?;
    let id = key.id.as_str();
    let existing = arr.iter().position(|t| t.get("id").and_then(|v| v.as_str()) == Some(id));
    match existing {
        Some(i) => *arr.get_mut(i).expect("index just found") = table,
        None => arr.push(table),
    }
    commit(path, &doc)
}

/// Revoke the `[[key]]` with `id` by stamping `revoked_at = now` (a soft delete:
/// the record is kept so audit can still attribute its past spend). Errors with
/// `NotFound` if no `[[key]]` carries that id (legacy `[bearer]` tokens have no
/// id and cannot be revoked this way).
pub fn revoke_key(path: &Path, id: &str, now: DateTime<Utc>) -> Result<(), KeyWriteError> {
    let mut doc = load_doc(path)?;
    let arr = doc
        .get_mut("key")
        .and_then(|i| i.as_array_of_tables_mut())
        .ok_or_else(|| KeyWriteError::NotFound(id.to_string()))?;
    let table = arr
        .iter_mut()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        .ok_or_else(|| KeyWriteError::NotFound(id.to_string()))?;
    table["revoked_at"] = toml_edit::value(now.to_rfc3339());
    commit(path, &doc)
}

#[cfg(test)]
#[path = "keys_write_tests.rs"]
mod keys_write_tests;
