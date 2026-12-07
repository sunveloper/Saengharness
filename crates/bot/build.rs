//! Shim: the logic lives in tested src modules (llvm-cov never measures build scripts).
//! The two process spawns the vendored tools need (the curl download, the npm install) live here,
//! not in `src/vendored_build.rs`: check-runtime keeps `Command::new` out of runtime code
//! (only crates/common/src/process), and a build script is build time, not runtime.
#[path = "src/build_version.rs"]
mod build_version;
#[path = "src/skill_pack.rs"]
mod skill_pack;
#[path = "src/system_prompt_pack.rs"]
mod system_prompt_pack;
#[path = "src/vendored_build.rs"]
mod vendored_build;

use std::path::Path;

/// The `npm` shim cmd runs (`npm` is a `.cmd` on Windows).
const NPM: &str = "npm";
const CURL_TIMEOUT_SECS: &str = "600";
/// GitHub's API answers 403 without one.
const USER_AGENT: &str = "saengharness-installer";

fn main() {
    skill_pack::build_main();
    system_prompt_pack::build_main();
    vendored_build::build_main(&mut fetch_url, &mut run_npm, NPM);
    version();
}

/// `cargo:rustc-env=SAENGHARNESS_BUILD_VERSION=...` from git ([`build_version::derive`]); reruns
/// when HEAD moves (`logs/HEAD` grows on every commit, checkout and merge).
fn version() {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    for path in ["HEAD", "logs/HEAD"] {
        if let Some(p) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    let version = build_version::derive(
        git(&["rev-parse", "--abbrev-ref", "HEAD"]).as_deref(),
        git(&["log", "-1", "--format=%s"]).as_deref(),
        git(&[
            "log",
            "-1",
            "--format=%cd",
            "--date=format-local:%Y-%m-%d-%H%M%S",
        ])
        .as_deref(),
    );
    println!("cargo:rustc-env={}={version}", build_version::ENV);
}

/// One URL over `curl.exe` (ships with Windows): the body, or the reason it failed.
fn fetch_url(url: &str) -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("saengharness-vendor-{}.bin", std::process::id()));
    let out = std::process::Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            CURL_TIMEOUT_SECS,
            "--max-filesize",
            &vendored_build::MAX_BYTES.to_string(),
            "-A",
            USER_AGENT,
            "-o",
        ])
        .arg(&tmp)
        .arg(url)
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let read = std::fs::read(&tmp).map_err(|e| format!("{}: {e}", tmp.display()));
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let start = lines.len().saturating_sub(3);
        return Err(format!("GET {url}: {}", lines[start..].join(" | ")));
    }
    read
}

/// `npm install --prefix <prefix> <spec>` through the `npm` shim (`npm` is a `.cmd` on Windows).
/// The first word stays unquoted: cmd strips quotes only when the command line starts with one,
/// and every later arg (a prefix with a space included) reaches npm as it was passed.
fn run_npm(shim: &str, prefix: &Path, spec: &str) -> Result<(), String> {
    std::fs::create_dir_all(prefix).map_err(|e| format!("{}: {e}", prefix.display()))?;
    let out = std::process::Command::new("cmd")
        .args(["/d", "/c", shim, "install", "--prefix"])
        .arg(prefix)
        .args([
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
        ])
        .arg(spec)
        .output()
        .map_err(|e| format!("cmd /c {shim}: {e}"))?;
    if !out.status.success() {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let start = lines.len().saturating_sub(3);
        return Err(format!(
            "npm install {spec} exited {}: {}",
            out.status,
            lines[start..].join(" | ")
        ));
    }
    Ok(())
}
