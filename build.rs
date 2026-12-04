//! Release builds on Windows MSVC embed a UAC manifest asking for administrator:
//! docs/lifecycle.md "Release manifest". Debug builds and tests stay unelevated.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = |key: &str| env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows"
        && target("CARGO_CFG_TARGET_ENV") == "msvc"
        && target("PROFILE") == "release"
    {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'"
        );
    }
}
