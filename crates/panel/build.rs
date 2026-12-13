//! Guards against shipping a blank panel.
//!
//! `ui/dist/index.html` is tracked in git but the hashed JS/CSS bundles it
//! references are build output (gitignored). Without `npm --prefix ui run build`
//! the daemon embeds an index.html whose scripts 404 into the SPA fallback, and
//! the panel renders as a blank page. Release-profile builds (`release`,
//! `dist`, `release-*`) fail here; debug builds only warn, since rust-embed
//! reads `ui/dist` from disk at runtime in debug.

use std::path::Path;

const HINT: &str = "run `npm --prefix ui ci && npm --prefix ui run build` before building";

fn main() {
    println!("cargo:rerun-if-changed=../../ui/dist");
    println!("cargo:rerun-if-changed=../../ui/dist/assets");

    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    let Some(problem) = check_dist(&dist) else { return };

    let msg = format!("panel UI is not built ({problem}); {HINT}");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        panic!("{msg}");
    }
    println!("cargo:warning={msg} (debug build continues; the panel will be blank until you do)");
}

/// Returns a description of what is missing, or `None` if every `/assets/...`
/// file referenced by `index.html` exists.
fn check_dist(dist: &Path) -> Option<String> {
    let index = match std::fs::read_to_string(dist.join("index.html")) {
        Ok(s) => s,
        Err(_) => return Some("ui/dist/index.html is missing".into()),
    };
    let mut referenced = 0;
    for chunk in index.split("\"/assets/").skip(1) {
        let Some(name) = chunk.split('"').next() else { continue };
        referenced += 1;
        if !dist.join("assets").join(name).is_file() {
            return Some(format!("ui/dist/assets/{name} is missing"));
        }
    }
    (referenced == 0).then(|| "ui/dist/index.html references no /assets/ bundle".into())
}
