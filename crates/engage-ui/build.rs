//! Embeds the root app.manifest (asInvoker + per-monitor-v2 DPI awareness)
//! into the UI binary via MSVC linker args. No new dependencies.
//!
//! The manifest is referenced by absolute path: the linker (mt.exe) resolves
//! relative /MANIFESTINPUT paths against the workspace root, not the crate dir,
//! and the repo path contains spaces (rustc quotes the arg correctly).

fn main() {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../app.manifest")
        .canonicalize()
        .expect("app.manifest must exist at the repo root");
    let manifest = manifest.to_str().expect("manifest path is valid Unicode");
    println!("cargo:rerun-if-changed={manifest}");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{manifest}");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
}
