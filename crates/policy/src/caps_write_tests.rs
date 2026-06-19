use crate::caps_file::CapsFile;
use crate::caps_write::{remove_cap, upsert_cap};
use crate::types::Cap;
use tempfile::tempdir;

fn cap(id: &str, action: &str, limit: i64) -> Cap {
    toml::from_str(&format!("id = \"{id}\"\nperiod = \"1d\"\nlimit_cents = {limit}\naction = \"{action}\"\n"))
        .unwrap()
}

#[test]
fn upsert_adds_then_updates_preserving_header_comment() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("caps.toml");
    std::fs::write(&path, "# my caps file\n").unwrap();

    upsert_cap(&path, &cap("daily", "block", 5000)).unwrap();
    let after_add = std::fs::read_to_string(&path).unwrap();
    assert!(after_add.contains("# my caps file"), "header comment preserved");
    assert_eq!(CapsFile::load_from_path(&path).unwrap().caps.len(), 1);

    upsert_cap(&path, &cap("daily", "alert", 9000)).unwrap(); // same id -> update
    let f = CapsFile::load_from_path(&path).unwrap();
    assert_eq!(f.caps.len(), 1, "no duplicate");
    assert_eq!(f.caps[0].limit_cents, 9000);
}

#[test]
fn remove_deletes_only_the_named_cap() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("caps.toml");
    upsert_cap(&path, &cap("a", "block", 100)).unwrap();
    upsert_cap(&path, &cap("b", "block", 200)).unwrap();
    remove_cap(&path, "a").unwrap();
    let f = CapsFile::load_from_path(&path).unwrap();
    assert_eq!(f.caps.len(), 1);
    assert_eq!(f.caps[0].id.as_str(), "b");
}

#[test]
fn scoped_caps_round_trip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("caps.toml");
    let scoped: Cap = toml::from_str(
        "id = \"anthropic-day\"\nperiod = \"1d\"\nlimit_cents = 5000\naction = \"block\"\n\
         [scope]\nprovider = \"anthropic\"\nagent_id = \"data-pipeline\"\n",
    )
    .unwrap();
    upsert_cap(&path, &scoped).unwrap();
    upsert_cap(&path, &cap("plain", "alert", 100)).unwrap(); // a second, unscoped cap
    let f = CapsFile::load_from_path(&path).unwrap();
    assert_eq!(f.caps.len(), 2);
    let a = f.caps.iter().find(|c| c.id.as_str() == "anthropic-day").unwrap();
    assert_eq!(a.scope.provider.as_deref(), Some("anthropic"));
    assert_eq!(a.scope.agent_id.as_deref(), Some("data-pipeline"));
}

#[test]
fn reset_field_round_trips_through_caps_toml() {
    use crate::types::BudgetReset;
    let dir = tempdir().unwrap();
    let path = dir.path().join("caps.toml");
    // A calendar (monthly) cap written via the same path the panel/CLI use.
    let monthly: Cap = toml::from_str(
        "id = \"billing\"\nperiod = \"30d\"\nlimit_cents = 50000\naction = \"block\"\nreset = \"monthly\"\n",
    )
    .unwrap();
    assert_eq!(monthly.reset, BudgetReset::Monthly);
    upsert_cap(&path, &monthly).unwrap();

    // The serialized TOML carries the scalar `reset` key...
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert!(on_disk.contains("reset = \"monthly\""), "reset serialized as a scalar: {on_disk}");

    // ...and reloads to the same value.
    let f = CapsFile::load_from_path(&path).unwrap();
    assert_eq!(f.caps.len(), 1);
    assert_eq!(f.caps[0].reset, BudgetReset::Monthly);

    // A second, omitted-reset cap defaults to Rolling (back-compat).
    upsert_cap(&path, &cap("legacy", "alert", 100)).unwrap();
    let f = CapsFile::load_from_path(&path).unwrap();
    let legacy = f.caps.iter().find(|c| c.id.as_str() == "legacy").unwrap();
    assert_eq!(legacy.reset, BudgetReset::Rolling);
}

#[test]
fn write_is_atomic_no_temp_left() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("caps.toml");
    upsert_cap(&path, &cap("x", "block", 1)).unwrap();
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("caps.toml."))
        .collect();
    assert!(leftovers.is_empty(), "atomic rename leaves no temp file");
}
