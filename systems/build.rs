//! The checksums of the Windows-only files the installer brings along
//! (`scripts/stage-windows.sh`), for the helper: it runs them as
//! administrator and installs only what it knows. Empty when they were not
//! prepared, as in every build for Linux.

use std::path::Path;

fn main() {
    let sums = "../target/systems-windows/SHA256SUMS";
    // Cargo would build again every time for a missing file; the script that
    // makes it touches this one.
    if Path::new(sums).exists() {
        println!("cargo::rerun-if-changed={sums}");
    }
    println!("cargo::rerun-if-changed=build.rs");
    let text = std::fs::read_to_string(sums).unwrap_or_default();
    let out = std::env::var_os("OUT_DIR").expect("set by cargo");
    std::fs::write(Path::new(&out).join("windows-sums"), text).expect("OUT_DIR is writable");
}
