//! Gathers the vendored tools at build time and embeds them into the exe
//! (docs/craft.md#vendored-tools): craft-anything (built from `vendors/craft-anything-patched`
//! by `cargo xtask craft-build` into [`CRAFT_BUILT_DIR`] of the cache, zipped here; owner
//! 2026-11-17, was the pinned release zip), rea-agents (npm-installed into a prefix, then
//! zipped), cua-driver and rust-anything (each an upstream GitHub release zip, sha256 checked;
//! rust-anything since 2026-12-04, was a locally built vendored source). Owner 2026-12-09: the
//! newest upstream release by default (npm `latest` for REA, the GitHub releases API for the
//! other two); `SAENGHARNESS_VENDOR_CHANNEL=pinned` at build time ([`CHANNEL_VAR`]) forces the
//! pins. A latest that fails falls back to the newest cached zip, else the pin, with one
//! `cargo:warning` naming the reason. Downloads are cached by version (+ sha) in
//! [`cache_dir`] outside OUT_DIR, so a fresh OUT_DIR (llvm-cov, clean) copies instead of
//! downloading. A tool that cannot be fetched or was never built only prints a `cargo:warning`
//! and is left out — the build never hard-fails on the network or a missing craft build.
//! Everything lands in OUT_DIR; `vendored.rs` includes it with `include_bytes!`.
//!
//! Compiled twice: as this lib module (tested) and by `crates/bot/build.rs` through `#[path]`,
//! so it uses only std, `sha2`, `zip` and `serde_json`. [`build_main`] is the one fn that prints
//! `cargo:` lines. The network and the npm run run through the injected [`Fetch`] / [`CmdRun`]
//! seams — no `Command::new` here: build.rs owns the real ones (check-runtime keeps spawning out
//! of runtime code), tests never touch the seams.

use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::skill_pack::zip_files;

/// Sub dir of [`cache_dir`] where `cargo xtask craft-build` leaves the craft CLI built from
/// `vendors/craft-anything-patched`: [`CRAFT_EXE`] + [`CRAFT_VERSION_FILE`] (the crate version
/// plus the exe's sha256 prefix, e.g. `0.6.1+ab12cd34`; the bot's VERSION marker, so a rebuilt
/// exe re-extracts on the next boot).
pub const CRAFT_BUILT_DIR: &str = "craft-patched";
/// The craft CLI as `cargo xtask craft-build` copies it.
pub const CRAFT_EXE: &str = "craft-anything-cli.exe";
/// Beside [`CRAFT_EXE`]: its version line, written by `cargo xtask craft-build`.
pub const CRAFT_VERSION_FILE: &str = "VERSION";
/// rust-anything (owner 2026-12-04, docs/rust-anything.md): `(version, url, sha256)` of the
/// upstream Windows x64 release zip, the fallback of the latest release (the sha is the zip's own
/// sha256).
pub const PINNED_RUST_ANYTHING: (&str, &str, &str) = (
    "5.1.1",
    "https://github.com/erkamyaman/rust-anything/releases/download/v5.1.1/rust-anything-v5.1.1-x86_64-pc-windows-msvc.zip",
    "cc363391d5f7bc785cc06431e7f2dfa38e08fa8c63a25be960963d62ccf65ee9",
);
/// cua-driver (owner 2026-11-10, computer use; docs/computer.md): `(version, url, sha256)` of the
/// Windows x64 binary zip, the fallback of the latest release (the sha is hermes-agent's
/// `pm/lock.json` entry and the release's `checksums.txt`).
pub const PINNED_CUA: (&str, &str, &str) = (
    "0.21.0",
    "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.21.0/cua-driver-rs-0.21.0-windows-x86_64-binary.zip",
    "d63f6a78e65afc06524048f5557fed36cdf01f0a8a680236e93c9a2fb3587f44",
);
const NPM_API: &str = "https://registry.npmjs.org/rea-agents/latest";
/// Used when the registry answers nothing usable: the version the 2026-11-03 smokes ran.
const PINNED_REA: &str = "6.8.0";
/// Ceiling on one download (the craft zip is ~63 MB).
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Build-time switch: `pinned` = the pins only, no API call; unset or anything else = latest.
pub const CHANNEL_VAR: &str = "SAENGHARNESS_VENDOR_CHANNEL";
/// Set by `cargo xtask install` to the current unix seconds: a new value reruns this script, so
/// every install re-resolves the latest releases (a plain `cargo build` leaves it unset).
pub const STAMP_VAR: &str = "SAENGHARNESS_VENDOR_STAMP";
/// `(version, url, sha256)` of a pinned release zip.
type Pin = (&'static str, &'static str, &'static str);

/// One tool shipped as an upstream GitHub release zip.
struct Upstream {
    /// Bundle kind (`<kind>.zip`, cache `<kind>-<ver>-<sha>.zip`).
    kind: &'static str,
    /// Name in the `cargo:warning` lines.
    name: &'static str,
    /// Releases API URL: one release object or a list, newest first.
    api: &'static str,
    /// The newest release whose tag starts with this; the rest of the tag is the version.
    tag_prefix: &'static str,
    /// Fallback; its URL is the asset pattern (the pin version swapped for the new one).
    pin: Pin,
}

const CUA: Upstream = Upstream {
    kind: "cua",
    name: "cua-driver",
    // trycua/cua ships several products: the list, filtered by tag.
    api: "https://api.github.com/repos/trycua/cua/releases?per_page=100",
    tag_prefix: "cua-driver-rs-v",
    pin: PINNED_CUA,
};

const RUST_ANYTHING: Upstream = Upstream {
    kind: "rust-anything",
    name: "rust-anything",
    api: "https://api.github.com/repos/erkamyaman/rust-anything/releases/latest",
    tag_prefix: "v",
    pin: PINNED_RUST_ANYTHING,
};
/// Sub dir of the cargo target dir that keeps downloaded bundles across OUT_DIRs.
pub const CACHE_DIR: &str = "vendored-cache";
/// File the generated `BUNDLES` slice is written to, in the out dir.
pub const CODE_FILE: &str = "vendored_bundle.rs";
/// Sub dir of the out dir holding `<kind>.zip` + `<kind>.version` per bundle.
pub const ZIP_DIR: &str = "vendored_tools";

/// One URL's bytes, borrowed for the call.
pub type Fetch<'a> = dyn FnMut(&str) -> Result<Vec<u8>, String> + 'a;

/// One `npm install` through the shim name: `(shim, prefix, spec)`, borrowed for the call.
pub type CmdRun<'a> = dyn FnMut(&str, &Path, &str) -> Result<(), String> + 'a;

/// One bundle that landed in OUT_DIR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    /// `"craft"`, `"rea"` or `"cua"`.
    pub kind: &'static str,
    pub version: String,
}

/// The build script's body: [`build`] on cargo's env, its `cargo:` lines printed; an error
/// fails the build with one line. `fetch` and `run_cmd` are the real seams from `build.rs`.
pub fn build_main(fetch: &mut Fetch<'_>, run_cmd: &mut CmdRun<'_>, npm: &str) {
    // config-ok: a build-time switch, not a bot setting
    // silent-ok: unset = the default channel (latest)
    let latest = latest_channel(std::env::var(CHANNEL_VAR).ok().as_deref());
    // silent-ok: no LOCALAPPDATA = the cache falls back to the target dir
    let local = std::env::var("LOCALAPPDATA").ok();
    // silent-ok: an unset var is reported by `build` as one error line
    match build(
        std::env::var("OUT_DIR").ok().as_deref(),
        local.as_deref(),
        latest,
        fetch,
        run_cmd,
        npm,
    ) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
        }
        Err(error) => {
            eprintln!("bot build.rs: {error}");
            std::process::exit(1);
        }
    }
}

/// Fills `out` (`OUT_DIR`) with one zip + version file per landed tool and writes
/// [`CODE_FILE`]; the `cargo:` lines (rerun on [`CHANNEL_VAR`], [`STAMP_VAR`] and the craft
/// build's VERSION file; per tool a `source=` line or the warning why it did not land, plus one
/// warning per latest fallback). `latest` = ask the upstream APIs first.
pub fn build(
    out: Option<&str>,
    local: Option<&str>,
    latest: bool,
    fetch: &mut Fetch<'_>,
    run_cmd: &mut CmdRun<'_>,
    npm: &str,
) -> Result<Vec<String>, String> {
    let Some(out) = out else {
        return Err("OUT_DIR must be set".to_owned());
    };
    let out = Path::new(out);
    let zips = out.join(ZIP_DIR);
    std::fs::create_dir_all(&zips).map_err(|e| format!("cannot create {}: {e}", zips.display()))?;
    let cache = cache_dir(local, out);
    let mut lines = vec![
        format!("cargo:rerun-if-env-changed={CHANNEL_VAR}"),
        format!("cargo:rerun-if-env-changed={STAMP_VAR}"),
        format!(
            "cargo:rerun-if-changed={}",
            cache
                .join(CRAFT_BUILT_DIR)
                .join(CRAFT_VERSION_FILE)
                .display()
        ),
    ];
    let mut landed = Vec::new();
    match craft(&zips, &cache) {
        Ok(version) => landed.push(Landed {
            kind: "craft",
            version,
        }),
        Err(warn) => lines.push(format!("cargo:warning=vendored: craft-anything: {warn}")),
    }
    match upstream(&RUST_ANYTHING, &zips, &cache, latest, fetch, &mut lines) {
        Ok(version) => landed.push(Landed {
            kind: "rust-anything",
            version,
        }),
        Err(warn) => lines.push(format!("cargo:warning=vendored: rust-anything: {warn}")),
    }
    let (rea_version, source) = rea_version(latest, fetch, &mut lines);
    match rea(&zips, &cache, &rea_version, run_cmd, npm) {
        Ok(version) => {
            lines.push(source_line("rea-agents", &version, source));
            landed.push(Landed {
                kind: "rea",
                version,
            })
        }
        Err(warn) => lines.push(format!("cargo:warning=vendored: rea-agents: {warn}")),
    }
    match upstream(&CUA, &zips, &cache, latest, fetch, &mut lines) {
        Ok(version) => landed.push(Landed {
            kind: "cua",
            version,
        }),
        Err(warn) => lines.push(format!("cargo:warning=vendored: cua-driver: {warn}")),
    }
    let code = out.join(CODE_FILE);
    std::fs::write(&code, bundles_code(&landed))
        .map_err(|e| format!("cannot write {}: {e}", code.display()))?;
    Ok(lines)
}

/// The download cache: `<LOCALAPPDATA>\Saengharness\vendored-cache` (outside target\, so
/// `saengharness-clean.cmd` keeps it); without `local`: `<target dir>/vendored-cache`,
/// the target dir being the topmost ancestor of `out` holding cargo's `CACHEDIR.TAG`; `out`
/// itself when none does.
pub fn cache_dir(local: Option<&str>, out: &Path) -> std::path::PathBuf {
    if let Some(local) = local.map(str::trim).filter(|l| !l.is_empty()) {
        return Path::new(local).join("Saengharness").join(CACHE_DIR);
    }
    out.ancestors()
        .filter(|dir| dir.join("CACHEDIR.TAG").is_file())
        .last()
        .unwrap_or(out)
        .join(CACHE_DIR)
}

/// craft-anything's version: the CLI `cargo xtask craft-build` left in
/// `<cache>/craft-patched/` (exe + VERSION), zipped as `craft.zip` unless OUT_DIR already holds
/// that version. No network. The warning text when nothing was built (run the xtask first).
fn craft(zips: &Path, cache: &Path) -> Result<String, String> {
    built_cli(zips, cache, "craft", CRAFT_BUILT_DIR, CRAFT_EXE)
}

/// The craft CLI `cargo xtask craft-build` built into `<cache>/<dir>/` (exe + VERSION), zipped as
/// `<kind>.zip` unless OUT_DIR already holds that version; the warning names the xtask to run.
fn built_cli(
    zips: &Path,
    cache: &Path,
    kind: &str,
    dir: &str,
    exe_name: &str,
) -> Result<String, String> {
    let built = cache.join(dir);
    let exe = built.join(exe_name);
    let version_file = built.join(CRAFT_VERSION_FILE);
    let task = "craft-build";
    let version = std::fs::read_to_string(&version_file)
        .map(|t| t.trim().to_owned())
        .ok() // silent-ok: reported below as one warning
        .filter(|v| !v.is_empty() && exe.is_file())
        .ok_or_else(|| {
            format!(
                "no built CLI at {} (run `cargo xtask {task}`)",
                built.display()
            )
        })?;
    let zip_path = zips.join(format!("{kind}.zip"));
    let out_version = zips.join(format!("{kind}.version"));
    if cached(&out_version, &zip_path, &version) {
        return Ok(version);
    }
    let bytes = zip_files(&built, &[exe_name.to_owned()])?;
    write_bundle(&zip_path, &out_version, &bytes, &version)?;
    Ok(version)
}

/// The VERSION line `cargo xtask craft-build` writes for a built CLI: `<crate version>+<sha8>`
/// of the exe bytes, so a rebuilt exe of the same crate version is a new version to the bot's
/// extractor. The xtask keeps its own copy of this formula (it cannot depend on `bot`); the smoke
/// `tests/smoke_craft_build.rs` holds the two together. Unused by build.rs itself.
#[allow(dead_code)]
pub fn craft_version(crate_version: &str, exe: &[u8]) -> String {
    format!("{}+{}", crate_version.trim(), &sha256_hex(exe)[..8])
}

/// `false` only for `pinned` (any case): the value of [`CHANNEL_VAR`].
fn latest_channel(value: Option<&str>) -> bool {
    !value.is_some_and(|v| v.trim().eq_ignore_ascii_case("pinned"))
}

/// `cargo:warning=vendored: <name> <version> source=<source>`: what install output shows.
fn source_line(name: &str, version: &str, source: &str) -> String {
    format!("cargo:warning=vendored: {name} {version} source={source}")
}

/// The `up` zip's version, sha256 checked. With `latest`: the newest release the API names; that
/// failing (API error, no asset, no digest, sha mismatch): the newest cached zip, else the pin, with
/// one warning naming the reason. Each landing pushes its [`source_line`]. The error text when
/// not even the pin landed.
fn upstream(
    up: &Upstream,
    zips: &Path,
    cache: &Path,
    latest: bool,
    fetch: &mut Fetch<'_>,
    lines: &mut Vec<String>,
) -> Result<String, String> {
    let name = up.name;
    if latest {
        let picked = fetch(up.api)
            .and_then(|bytes| text_of(&bytes))
            .and_then(|text| github_pick(&text, up.tag_prefix, up.pin));
        let why = match picked {
            Ok((version, url, sha)) => {
                match fetch_zip(up.kind, zips, cache, fetch, &version, &url, &sha) {
                    Ok(version) => {
                        lines.push(source_line(name, &version, "latest"));
                        return Ok(version);
                    }
                    Err(e) => e,
                }
            }
            Err(e) => e,
        };
        // A cached zip older than the pin loses to the pin.
        let cached = newest_cached(cache, up.kind)
            .filter(|(version, _)| version_key(version) >= version_key(up.pin.0));
        if let Some((version, sha)) = cached {
            let url = up.pin.1.replace(up.pin.0, &version);
            match fetch_zip(up.kind, zips, cache, fetch, &version, &url, &sha) {
                Ok(version) => {
                    lines.push(format!(
                        "cargo:warning=vendored: {name} latest unavailable ({why}), using cache {version}"
                    ));
                    lines.push(source_line(name, &version, "cache"));
                    return Ok(version);
                }
                Err(e) => lines.push(format!(
                    "cargo:warning=vendored: {name} cached {version} unusable ({e})"
                )),
            }
        }
        lines.push(format!(
            "cargo:warning=vendored: {name} latest unavailable ({why}), using pin {}",
            up.pin.0
        ));
    }
    let (version, url, sha) = up.pin;
    let version = fetch_zip(up.kind, zips, cache, fetch, version, url, sha)?;
    lines.push(source_line(name, &version, "pin"));
    Ok(version)
}

/// `(version, url, sha256)` from a GitHub releases API answer (one release or a list, newest
/// first): the first non-draft release tagged `<tag_prefix><version>`, its asset named like the
/// pin's file with the version swapped, and that asset's `digest` (`sha256:<hex>`).
fn github_pick(text: &str, tag_prefix: &str, pin: Pin) -> Result<(String, String, String), String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("release JSON: {e}"))?;
    let releases = match doc {
        Value::Array(list) => list,
        one => vec![one],
    };
    let (release, version) = releases
        .iter()
        .filter(|r| r.get("draft").and_then(Value::as_bool) != Some(true))
        .find_map(|r| {
            let tag = r.get("tag_name")?.as_str()?;
            let version = tag.strip_prefix(tag_prefix)?.trim();
            (!version.is_empty()).then(|| (r, version.to_owned()))
        })
        .ok_or_else(|| format!("no release tagged {tag_prefix}*"))?;
    let pin_file = pin.1.rsplit('/').next().unwrap_or(pin.1);
    let want = pin_file.replace(pin.0, &version);
    let asset = release
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| {
            assets
                .iter()
                .find(|a| a.get("name").and_then(Value::as_str) == Some(want.as_str()))
        })
        .ok_or_else(|| format!("release {version} has no asset {want}"))?;
    let url = asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("asset {want} has no browser_download_url"))?;
    let sha = asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|hex| is_sha256(hex))
        .ok_or_else(|| format!("asset {want} has no sha256 digest"))?;
    Ok((version, url.to_owned(), sha.to_ascii_lowercase()))
}

fn is_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `(version, sha)` of the newest `<kind>-<version>-<sha>.zip` in `cache` (numeric version order).
fn newest_cached(cache: &Path, kind: &str) -> Option<(String, String)> {
    let prefix = format!("{kind}-");
    std::fs::read_dir(cache)
        .ok()? // silent-ok: no cache dir = no cached copy; the caller warns and takes the pin
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?; // silent-ok: not a cache zip
            let stem = name.strip_prefix(&prefix)?.strip_suffix(".zip")?;
            let (version, sha) = stem.rsplit_once('-')?;
            (!version.is_empty() && is_sha256(sha)).then(|| (version.to_owned(), sha.to_owned()))
        })
        .max_by(|a, b| version_key(&a.0).cmp(&version_key(&b.0)))
}

/// Numeric parts of a version (`0.73.7` = `[0, 73, 7]`) for ordering; a non-number part is 0.
fn version_key(version: &str) -> Vec<u64> {
    version
        .split(['.', '-', '+'])
        .map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0) // silent-ok: a non-number part sorts as 0
        })
        .collect()
}

/// The `kind` zip for `(version, url, sha)`: kept when OUT_DIR already holds that version, copied
/// from the cache when a cached copy matches `sha`, else downloaded, checked and cached.
fn fetch_zip(
    kind: &str,
    zips: &Path,
    cache: &Path,
    fetch: &mut Fetch<'_>,
    version: &str,
    url: &str,
    sha: &str,
) -> Result<String, String> {
    let zip_path = zips.join(format!("{kind}.zip"));
    let version_file = zips.join(format!("{kind}.version"));
    if cached(&version_file, &zip_path, version) {
        return Ok(version.to_owned());
    }
    let hit = cache.join(format!("{kind}-{version}-{sha}.zip"));
    let from_cache = std::fs::read(&hit)
        .ok() // silent-ok: no cached copy = download
        .filter(|bytes| sha256_hex(bytes).eq_ignore_ascii_case(sha));
    let bytes = match from_cache {
        Some(bytes) => bytes,
        None => {
            let bytes = fetch(url)?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(format!("{url}: {} bytes over the cap", bytes.len()));
            }
            let got = sha256_hex(&bytes);
            if !got.eq_ignore_ascii_case(sha) {
                return Err(format!("{url}: sha256 {got}, release says {sha}"));
            }
            store(&hit, &bytes);
            bytes
        }
    };
    write_bundle(&zip_path, &version_file, &bytes, version)?;
    Ok(version.to_owned())
}

/// Best-effort cache write: a failure only costs a download next time.
fn store(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        // silent-ok: the cache is an optimization; the bundle itself is written separately
        let _ = std::fs::create_dir_all(parent);
    }
    // silent-ok: the cache is an optimization; the bundle itself is written separately
    let _ = std::fs::write(path, bytes);
}

/// rea-agents' version and its source: with `latest` the registry's (`latest`), else or when the
/// registry answers nothing usable the pin (`pin`; the latter with one warning).
fn rea_version(
    latest: bool,
    fetch: &mut Fetch<'_>,
    lines: &mut Vec<String>,
) -> (String, &'static str) {
    if latest {
        let asked = fetch(NPM_API)
            .and_then(|bytes| text_of(&bytes))
            .and_then(|text| {
                npm_version(&text).ok_or_else(|| format!("{NPM_API}: no version field"))
            });
        match asked {
            Ok(version) => return (version, "latest"),
            Err(why) => lines.push(format!(
                "cargo:warning=vendored: rea-agents latest unavailable ({why}), using pin {PINNED_REA}"
            )),
        }
    }
    (PINNED_REA.to_owned(), "pin")
}

/// rea-agents `version`: npm-installed into `<zips>/rea-pkg` when neither OUT_DIR nor the cache
/// holds that version, then zipped whole (deps included) and cached. The warning text when it did
/// not land.
fn rea(
    zips: &Path,
    cache: &Path,
    version: &str,
    run_cmd: &mut CmdRun<'_>,
    npm: &str,
) -> Result<String, String> {
    let version = version.to_owned();
    let zip_path = zips.join("rea.zip");
    if cached(&zips.join("rea.version"), &zip_path, &version) {
        return Ok(version);
    }
    let hit = cache.join(format!("rea-{version}.zip"));
    // silent-ok: no cached copy = npm install below
    if let Ok(bytes) = std::fs::read(&hit) {
        write_bundle(&zip_path, &zips.join("rea.version"), &bytes, &version)?;
        return Ok(version);
    }
    let prefix = zips.join("rea-pkg");
    run_cmd(npm, &prefix, &format!("rea-agents@{version}"))?;
    let scripts = prefix
        .join("node_modules")
        .join("rea-agents")
        .join("scripts")
        .join("rea.mjs");
    if !scripts.is_file() {
        return Err(format!("npm install left no {}", scripts.display()));
    }
    let mut files = Vec::new();
    walk(&prefix, &prefix, &mut files)?;
    files.sort();
    let bytes = zip_files(&prefix, &files)?;
    store(&hit, &bytes);
    write_bundle(&zip_path, &zips.join("rea.version"), &bytes, &version)?;
    Ok(version)
}

/// `version` file says `version` and the zip exists: the cached copy already is this version.
fn cached(version_file: &Path, zip: &Path, version: &str) -> bool {
    zip.is_file() && std::fs::read_to_string(version_file).is_ok_and(|t| t.trim() == version)
}

fn write_bundle(
    zip: &Path,
    version_file: &Path,
    bytes: &[u8],
    version: &str,
) -> Result<(), String> {
    std::fs::write(zip, bytes).map_err(|e| format!("cannot write {}: {e}", zip.display()))?;
    std::fs::write(version_file, version)
        .map_err(|e| format!("cannot write {}: {e}", version_file.display()))?;
    Ok(())
}

/// `version` of an npm registry document.
fn npm_version(text: &str) -> Option<String> {
    let doc: Value = serde_json::from_str(text).ok()?; // silent-ok: the caller warns
    let version = doc.get("version")?.as_str()?.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

/// lowercase hex sha256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// `text` as UTF-8.
fn text_of(bytes: &[u8]) -> Result<String, String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| "not UTF-8".to_owned())
}

/// Files under `dir` as `/`-joined paths relative to `root`.
fn walk(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            walk(root, &path, files)?;
        } else {
            // silent-ok: every path walked from root starts with root
            let rel = path.strip_prefix(root).unwrap_or(&path);
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

/// The `&[crate::vendored::Bundle]` expression `vendored::BUNDLES` includes.
pub fn bundles_code(packed: &[Landed]) -> String {
    let mut code = String::from("// generated by crates/bot/build.rs — do not edit\n&[\n");
    for p in packed {
        let (kind, version) = (&p.kind, &p.version);
        code.push_str(&format!(
            "    crate::vendored::Bundle {{ kind: {kind:?}, version: {version:?}, \
             zip: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{ZIP_DIR}/{kind}.zip\")) }},\n"
        ));
    }
    code.push_str("]\n");
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A test's temp dir, removed when the test ends (derefs to its path).
    struct Tmp(PathBuf);

    impl std::ops::Deref for Tmp {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(name: &str) -> Tmp {
        // No spaces: the fake npm shim runs through `cmd`, which splits an unquoted first word.
        let dir =
            std::env::temp_dir().join(format!("vendored-build-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    const ZIP_BYTES: &[u8] = b"zip-bytes";
    const EXE_BYTES: &[u8] = b"fake craft cli";

    /// What `cargo xtask craft-build` leaves in the cache: the exe and its VERSION line.
    fn built_craft(cache: &Path, exe: &[u8]) -> String {
        let built = cache.join(CRAFT_BUILT_DIR);
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join(CRAFT_EXE), exe).unwrap();
        let version = craft_version("9.9.9", exe);
        std::fs::write(built.join(CRAFT_VERSION_FILE), &version).unwrap();
        version
    }

    /// 2026-11-16: every run left its `vendored-build-<name>-<pid>` dirs in `%TEMP%`; `tmp` now
    /// removes its dir when the test ends.
    #[test]
    fn a_test_dir_is_gone_when_its_guard_drops() {
        let path = {
            let dir = tmp("drop");
            std::fs::write(dir.join("f"), b"x").unwrap();
            dir.to_path_buf()
        };
        assert!(!path.exists(), "{} left behind", path.display());
    }

    /// A .cmd shim standing in for npm: it creates the rea.mjs tree under its %3 (--prefix).
    fn fake_npm(dir: &Path, version: &str) -> String {
        let shim = dir.join("fake-npm.cmd");
        let body = format!(
            "@echo off\r\nmkdir \"%~3\\node_modules\\rea-agents\\scripts\" 2>nul\r\necho // rea > \"%~3\\node_modules\\rea-agents\\scripts\\rea.mjs\"\r\necho {{\"version\":\"{version}\"}} > \"%~3\\node_modules\\rea-agents\\package.json\"\r\n"
        );
        std::fs::write(&shim, body).unwrap();
        shim.to_str().unwrap().to_owned()
    }

    /// Owner 2026-11-17: craft comes from `vendors/craft-anything-patched` built by
    /// `cargo xtask craft-build`, never from a release download.
    #[test]
    fn craft_zips_the_built_cli_from_the_cache_and_never_fetches() {
        let out = tmp("craft-built");
        let cache = out.join("cache");
        // Nothing built yet: one warning naming the xtask, nothing written.
        let err = craft(&out, &cache).unwrap_err();
        assert!(err.contains("cargo xtask craft-build"), "{err}");
        assert!(!out.join("craft.zip").exists());

        let version = built_craft(&cache, EXE_BYTES);
        assert_eq!(craft(&out, &cache).unwrap(), version);
        assert_eq!(
            std::fs::read_to_string(out.join("craft.version")).unwrap(),
            version
        );
        let zip = std::fs::read(out.join("craft.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        assert_eq!(archive.len(), 1);
        let mut entry = archive.by_index(0).unwrap();
        assert_eq!(entry.name().unwrap(), CRAFT_EXE);
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
        assert_eq!(bytes, EXE_BYTES);

        // A rebuilt exe of the same crate version is a new version: the zip is rewritten.
        let rebuilt = built_craft(&cache, b"fake craft cli v2");
        assert_ne!(rebuilt, version);
        assert!(rebuilt.starts_with("9.9.9+"), "{rebuilt}");
        assert_eq!(craft(&out, &cache).unwrap(), rebuilt);
        assert_eq!(
            std::fs::read_to_string(out.join("craft.version")).unwrap(),
            rebuilt
        );
    }

    /// Owner 2026-12-04: rust-anything is the pinned upstream release zip, sha-checked like cua.
    #[test]
    fn rust_anything_pin_lands_sha_checked() {
        assert_eq!(PINNED_RUST_ANYTHING.0, "5.1.1");
        assert!(PINNED_RUST_ANYTHING.1.contains("/v5.1.1/"));
        let out = tmp("ra-pin");
        let cache = out.join("cache");
        let sha = sha256_hex(ZIP_BYTES);
        let mut fetch = |_: &str| -> Result<Vec<u8>, String> { Ok(ZIP_BYTES.to_vec()) };
        let version = fetch_zip(
            "rust-anything",
            &out,
            &cache,
            &mut fetch,
            "5.1.1",
            "https://x/ra.zip",
            &sha,
        )
        .unwrap();
        assert_eq!(version, "5.1.1");
        assert_eq!(
            std::fs::read(out.join("rust-anything.zip")).unwrap(),
            ZIP_BYTES
        );
        assert_eq!(
            std::fs::read_to_string(out.join("rust-anything.version")).unwrap(),
            "5.1.1"
        );
        assert!(
            cache
                .join(format!("rust-anything-5.1.1-{sha}.zip"))
                .is_file()
        );

        // The pinned sha refuses other bytes.
        let bad = out.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        let mut lines = Vec::new();
        let err = upstream(
            &RUST_ANYTHING,
            &bad,
            &out.join("cache2"),
            false,
            &mut fetch,
            &mut lines,
        )
        .unwrap_err();
        assert!(lines.is_empty(), "{lines:?}");
        assert!(err.contains("release says"), "{err}");
        assert!(!bad.join("rust-anything.zip").exists());
    }

    #[test]
    fn npm_version_reads_the_field() {
        assert_eq!(
            npm_version(r#"{"version":"7.7.7"}"#).as_deref(),
            Some("7.7.7")
        );
        assert_eq!(npm_version("{}"), None);
    }

    /// The pinned-zip path (cua-driver): a cached copy is sha-checked, a tampered one is
    /// downloaded again.
    #[test]
    fn a_pinned_zip_lands_sha_checked_and_caches_by_version() {
        let out = tmp("pinned-zip");
        let cache = out.join("cache");
        let sha = sha256_hex(ZIP_BYTES);
        let calls = std::cell::Cell::new(0);
        let mut fetch = |_: &str| -> Result<Vec<u8>, String> {
            calls.set(calls.get() + 1);
            Ok(ZIP_BYTES.to_vec())
        };
        let land = |dir: &Path, fetch: &mut Fetch<'_>| {
            fetch_zip(
                "cua",
                dir,
                &cache,
                fetch,
                "9.9.9",
                "https://x/cua.zip",
                &sha,
            )
            .unwrap()
        };
        assert_eq!(land(&out, &mut fetch), "9.9.9");
        assert_eq!(std::fs::read(out.join("cua.zip")).unwrap(), ZIP_BYTES);
        assert_eq!(calls.get(), 1);

        // A rerun with the same version touches nothing.
        land(&out, &mut fetch);
        assert_eq!(calls.get(), 1);

        // A fresh OUT_DIR copies from the cache.
        let fresh = out.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        land(&fresh, &mut fetch);
        assert_eq!(std::fs::read(fresh.join("cua.zip")).unwrap(), ZIP_BYTES);
        assert_eq!(calls.get(), 1);

        // A cached copy whose sha no longer matches is downloaded again.
        for entry in std::fs::read_dir(&cache).unwrap() {
            std::fs::write(entry.unwrap().path(), b"tampered").unwrap();
        }
        let again = out.join("again");
        std::fs::create_dir_all(&again).unwrap();
        land(&again, &mut fetch);
        assert_eq!(std::fs::read(again.join("cua.zip")).unwrap(), ZIP_BYTES);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn the_cache_sits_in_the_topmost_cargo_target_dir() {
        let root = tmp("cache-dir");
        let out = root
            .join("target")
            .join("llvm-cov-target")
            .join("debug")
            .join("out");
        std::fs::create_dir_all(&out).unwrap();
        assert_eq!(
            cache_dir(None, &out),
            out.join(CACHE_DIR),
            "no tag: inside OUT_DIR"
        );
        std::fs::write(root.join("target").join("CACHEDIR.TAG"), "x").unwrap();
        std::fs::write(
            root.join("target")
                .join("llvm-cov-target")
                .join("CACHEDIR.TAG"),
            "x",
        )
        .unwrap();
        assert_eq!(cache_dir(None, &out), root.join("target").join(CACHE_DIR));

        // LOCALAPPDATA set: the cache lives there, outside target\ (saengharness-clean.cmd keeps it).
        let local = root.join("Local");
        assert_eq!(
            cache_dir(Some(local.to_str().unwrap()), &out),
            local.join("Saengharness").join(CACHE_DIR)
        );
        assert_eq!(
            cache_dir(Some("  "), &out),
            root.join("target").join(CACHE_DIR)
        );
    }

    #[test]
    fn build_keeps_the_tools_that_landed_and_warns_on_the_rest() {
        let out = tmp("build");
        let mut fetch = |url: &str| -> Result<Vec<u8>, String> {
            match url {
                NPM_API => Err("registry down".to_owned()),
                _ => Ok(ZIP_BYTES.to_vec()),
            }
        };
        // No LOCALAPPDATA: the cache is inside OUT_DIR (no CACHEDIR.TAG above it).
        built_craft(&out.join(CACHE_DIR), EXE_BYTES);
        // The npm shim name is a non-command: rea warns and stays out (no real npm run).
        let lines = build(
            Some(out.to_str().unwrap()),
            None,
            true,
            &mut fetch,
            &mut |_, _, _| Err("not a command".to_owned()),
            "cmd-not-a-real-npm",
        )
        .unwrap();
        // Each latest fails (registry down, the release API answers zip bytes) and warns; then
        // rust-anything and cua warn (ZIP_BYTES is not the pinned sha); rea warns (no npm).
        assert_eq!(lines.len(), 9, "{lines:?}");
        assert_eq!(
            lines[0],
            format!("cargo:rerun-if-env-changed={CHANNEL_VAR}")
        );
        assert_eq!(lines[1], format!("cargo:rerun-if-env-changed={STAMP_VAR}"));
        let lines: Vec<String> = lines
            .into_iter()
            .skip(1)
            .filter(|l| !l.contains("rust-anything") && !l.contains("latest unavailable"))
            .collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(
            lines[1],
            format!(
                "cargo:rerun-if-changed={}",
                out.join(CACHE_DIR)
                    .join(CRAFT_BUILT_DIR)
                    .join(CRAFT_VERSION_FILE)
                    .display()
            )
        );
        assert!(
            lines[2].contains("cargo:warning=vendored: rea-agents"),
            "{lines:?}"
        );
        assert!(
            lines[3].contains("cargo:warning=vendored: cua-driver") && lines[3].contains("sha256"),
            "{lines:?}"
        );
        assert!(out.join(ZIP_DIR).join("craft.zip").is_file());
        assert!(!out.join(ZIP_DIR).join("rust-anything.zip").exists());
        assert!(!out.join(ZIP_DIR).join("rea.zip").exists());
        assert!(!out.join(ZIP_DIR).join("cua.zip").exists());
        let code = std::fs::read_to_string(out.join(CODE_FILE)).unwrap();
        assert!(code.contains("kind: \"craft\""), "{code}");
        assert!(!code.contains("kind: \"rea\""), "{code}");
        assert!(!code.contains("kind: \"cua\""), "{code}");
        assert!(!code.contains("kind: \"rust-anything\""), "{code}");
        assert!(code.contains("include_bytes!"), "{code}");
    }

    #[test]
    fn a_build_without_a_craft_build_warns_and_keeps_the_rea_pin() {
        let out = tmp("no-craft");
        let urls = std::cell::RefCell::new(Vec::new());
        let mut fetch = |url: &str| -> Result<Vec<u8>, String> {
            urls.borrow_mut().push(url.to_owned());
            Ok(ZIP_BYTES.to_vec())
        };
        let mut npm =
            |_: &str, _: &Path, spec: &str| -> Result<(), String> { Err(spec.to_owned()) };
        // channel=pinned: no release API, no registry.
        let lines = build(
            Some(out.to_str().unwrap()),
            None,
            false,
            &mut fetch,
            &mut npm,
            "npm",
        )
        .unwrap();
        assert!(!out.join(ZIP_DIR).join("craft.zip").exists());
        assert!(
            lines
                .iter()
                .any(|l| l.contains("cargo:warning=vendored: craft-anything")
                    && l.contains("cargo xtask craft-build")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains(&format!("rea-agents@{PINNED_REA}"))),
            "{lines:?}"
        );
        // Only the pinned rust-anything and cua URLs are fetched: no release API, no registry.
        assert_eq!(
            urls.borrow().as_slice(),
            [PINNED_RUST_ANYTHING.1, PINNED_CUA.1]
        );
    }

    /// cua-driver (owner 2026-11-10, computer use): always the pin, sha-checked, cached like craft.
    #[test]
    fn the_cua_driver_pin_lands_sha_checked_and_never_asks_an_api() {
        let out = tmp("cua");
        let cache = out.join("cache");
        let urls = std::cell::RefCell::new(Vec::new());
        let mut fetch = |url: &str| -> Result<Vec<u8>, String> {
            urls.borrow_mut().push(url.to_owned());
            Ok(ZIP_BYTES.to_vec())
        };
        let err = upstream(&CUA, &out, &cache, false, &mut fetch, &mut Vec::new()).unwrap_err();
        assert!(err.contains("sha256"), "{err}");
        assert_eq!(urls.borrow().as_slice(), [PINNED_CUA.1]);
        assert!(!out.join("cua.zip").exists());

        // The right bytes land as cua.zip + cua.version and are cached by version + sha.
        let good = b"cua-driver-bytes";
        let sha = sha256_hex(good);
        let mut fetch = |_: &str| -> Result<Vec<u8>, String> { Ok(good.to_vec()) };
        let landed = fetch_zip(
            "cua",
            &out,
            &cache,
            &mut fetch,
            "0.0.1",
            "https://x/cua.zip",
            &sha,
        )
        .unwrap();
        assert_eq!(landed, "0.0.1");
        assert_eq!(std::fs::read(out.join("cua.zip")).unwrap(), good);
        assert_eq!(
            std::fs::read_to_string(out.join("cua.version")).unwrap(),
            "0.0.1"
        );
        assert!(cache.join(format!("cua-0.0.1-{sha}.zip")).is_file());
    }

    const NEW_BYTES: &[u8] = b"new release zip";
    const API: &str = "https://api.example.com/releases";

    /// A fake tool whose pin is [`ZIP_BYTES`] at 1.0.0.
    fn fake_up() -> Upstream {
        Upstream {
            kind: "tool",
            name: "tool",
            api: API,
            tag_prefix: "tool-v",
            pin: (
                "1.0.0",
                "https://x/download/tool-v1.0.0/tool-1.0.0-windows-x86_64.zip",
                Box::leak(sha256_hex(ZIP_BYTES).into_boxed_str()),
            ),
        }
    }

    /// A releases list: another product first, a draft, then the tool's 2.0.0 with `digest`.
    fn release_json(digest: Option<&str>) -> String {
        let digest = digest.map_or(String::new(), |d| format!(r#","digest":"{d}""#));
        format!(
            r#"[{{"tag_name":"other-v9.0.0","assets":[]}},
               {{"tag_name":"tool-v3.0.0","draft":true,"assets":[]}},
               {{"tag_name":"tool-v2.0.0","assets":[
                 {{"name":"tool-2.0.0-windows-arm64.zip","browser_download_url":"https://x/arm.zip","digest":"sha256:{}"}},
                 {{"name":"tool-2.0.0-windows-x86_64.zip","browser_download_url":"https://x/new.zip"{digest}}}]}}]"#,
            "0".repeat(64)
        )
    }

    /// `fetch` for [`fake_up`]: `api` answers the API, every zip URL answers `zip`; URLs recorded.
    fn fake_fetch<'a>(
        api: Result<String, String>,
        zip: &'a [u8],
        urls: &'a std::cell::RefCell<Vec<String>>,
    ) -> impl FnMut(&str) -> Result<Vec<u8>, String> + 'a {
        move |url: &str| {
            urls.borrow_mut().push(url.to_owned());
            match url {
                API => api.clone().map(String::into_bytes),
                "https://x/new.zip" => Ok(zip.to_vec()),
                _ => Ok(ZIP_BYTES.to_vec()),
            }
        }
    }

    #[test]
    fn github_pick_takes_the_tagged_release_its_asset_and_digest() {
        let sha = sha256_hex(NEW_BYTES);
        let json = release_json(Some(&format!("sha256:{}", sha.to_uppercase())));
        let (version, url, got) = github_pick(&json, "tool-v", fake_up().pin).unwrap();
        assert_eq!(
            (version.as_str(), url.as_str()),
            ("2.0.0", "https://x/new.zip")
        );
        assert_eq!(got, sha);
        // One release object (releases/latest) works too.
        let one = r#"{"tag_name":"tool-v1.0.0","assets":[]}"#;
        let err = github_pick(one, "tool-v", fake_up().pin).unwrap_err();
        assert!(
            err.contains("no asset tool-1.0.0-windows-x86_64.zip"),
            "{err}"
        );
        let err = github_pick("[]", "tool-v", fake_up().pin).unwrap_err();
        assert!(err.contains("no release tagged tool-v*"), "{err}");
        let err = github_pick(&release_json(None), "tool-v", fake_up().pin).unwrap_err();
        assert!(err.contains("no sha256 digest"), "{err}");
        // The real pins name their own file pattern.
        assert!(
            PINNED_CUA
                .1
                .ends_with("cua-driver-rs-0.21.0-windows-x86_64-binary.zip")
        );
        assert!(
            PINNED_RUST_ANYTHING
                .1
                .ends_with("rust-anything-v5.1.1-x86_64-pc-windows-msvc.zip")
        );
    }

    #[test]
    fn latest_lands_the_new_release_and_caches_it() {
        let out = tmp("up-latest");
        let cache = out.join("cache");
        let sha = sha256_hex(NEW_BYTES);
        let urls = std::cell::RefCell::new(Vec::new());
        let api = Ok(release_json(Some(&format!("sha256:{sha}"))));
        let mut fetch = fake_fetch(api, NEW_BYTES, &urls);
        let mut lines = Vec::new();
        let version = upstream(&fake_up(), &out, &cache, true, &mut fetch, &mut lines).unwrap();
        assert_eq!(version, "2.0.0");
        assert_eq!(lines, ["cargo:warning=vendored: tool 2.0.0 source=latest"]);
        assert_eq!(std::fs::read(out.join("tool.zip")).unwrap(), NEW_BYTES);
        assert!(cache.join(format!("tool-2.0.0-{sha}.zip")).is_file());
        assert_eq!(urls.borrow().as_slice(), [API, "https://x/new.zip"]);
    }

    #[test]
    fn a_missing_digest_falls_back_to_the_pin() {
        let out = tmp("up-nodigest");
        let urls = std::cell::RefCell::new(Vec::new());
        let mut fetch = fake_fetch(Ok(release_json(None)), NEW_BYTES, &urls);
        let mut lines = Vec::new();
        let up = fake_up();
        let version = upstream(&up, &out, &out.join("c"), true, &mut fetch, &mut lines).unwrap();
        assert_eq!(version, "1.0.0");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("cargo:warning=vendored: tool latest unavailable (")
                && lines[0].contains("no sha256 digest")
                && lines[0].ends_with("using pin 1.0.0"),
            "{lines:?}"
        );
        assert_eq!(lines[1], "cargo:warning=vendored: tool 1.0.0 source=pin");
        assert_eq!(urls.borrow().as_slice(), [API, up.pin.1]);
    }

    #[test]
    fn a_sha_mismatch_falls_back_to_the_pin() {
        let out = tmp("up-badsha");
        let urls = std::cell::RefCell::new(Vec::new());
        // The digest says NEW_BYTES, the download is other bytes.
        let api = Ok(release_json(Some(&format!(
            "sha256:{}",
            sha256_hex(NEW_BYTES)
        ))));
        let mut fetch = fake_fetch(api, b"tampered", &urls);
        let mut lines = Vec::new();
        let version = upstream(
            &fake_up(),
            &out,
            &out.join("c"),
            true,
            &mut fetch,
            &mut lines,
        )
        .unwrap();
        assert_eq!(version, "1.0.0");
        assert!(lines[0].contains("release says"), "{lines:?}");
        assert!(lines[0].ends_with("using pin 1.0.0"), "{lines:?}");
        assert!(
            !out.join("c")
                .join(format!("tool-2.0.0-{}.zip", sha256_hex(b"tampered")))
                .exists()
        );
    }

    #[test]
    fn an_api_error_uses_the_newest_cached_zip() {
        let out = tmp("up-cache");
        let cache = out.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let sha = sha256_hex(NEW_BYTES);
        std::fs::write(cache.join(format!("tool-2.0.0-{sha}.zip")), NEW_BYTES).unwrap();
        // An older cached version and a stray file are ignored.
        let old = sha256_hex(b"old");
        std::fs::write(cache.join(format!("tool-1.10.0-{old}.zip")), b"old").unwrap();
        std::fs::write(cache.join("tool-notes.zip"), b"x").unwrap();
        let urls = std::cell::RefCell::new(Vec::new());
        let mut fetch = fake_fetch(Err("HTTP 403".to_owned()), NEW_BYTES, &urls);
        let mut lines = Vec::new();
        let version = upstream(&fake_up(), &out, &cache, true, &mut fetch, &mut lines).unwrap();
        assert_eq!(version, "2.0.0");
        assert_eq!(
            lines,
            [
                "cargo:warning=vendored: tool latest unavailable (HTTP 403), using cache 2.0.0",
                "cargo:warning=vendored: tool 2.0.0 source=cache",
            ]
        );
        assert_eq!(std::fs::read(out.join("tool.zip")).unwrap(), NEW_BYTES);
        assert_eq!(urls.borrow().as_slice(), [API], "no download");
    }

    #[test]
    fn channel_pinned_never_calls_the_api() {
        assert!(latest_channel(None));
        assert!(latest_channel(Some("latest")));
        assert!(!latest_channel(Some(" Pinned ")));
        let out = tmp("up-pinned");
        let urls = std::cell::RefCell::new(Vec::new());
        let mut fetch = fake_fetch(Ok(release_json(None)), NEW_BYTES, &urls);
        let mut lines = Vec::new();
        let up = fake_up();
        let version = upstream(&up, &out, &out.join("c"), false, &mut fetch, &mut lines).unwrap();
        assert_eq!(version, "1.0.0");
        assert_eq!(lines, ["cargo:warning=vendored: tool 1.0.0 source=pin"]);
        assert_eq!(urls.borrow().as_slice(), [up.pin.1]);
        // REA: pinned asks no registry.
        let mut never = |url: &str| -> Result<Vec<u8>, String> { panic!("fetched {url}") };
        let mut lines = Vec::new();
        assert_eq!(
            rea_version(false, &mut never, &mut lines),
            (PINNED_REA.to_owned(), "pin")
        );
        assert!(lines.is_empty());
    }

    #[test]
    fn version_key_orders_numerically() {
        assert!(version_key("0.73.10") > version_key("0.73.9"));
        assert!(version_key("5.2.0") > version_key("5.1.1"));
    }

    #[test]
    fn text_of_rejects_non_utf8() {
        assert_eq!(text_of(b"\xff\xfe"), Err("not UTF-8".to_owned()));
    }

    #[test]
    fn build_main_reads_the_out_dir_env_and_reports() {
        // SAFETY: the only OUT_DIR reader among the lib tests is this test; build_main writes
        // the codegen into the temp dir, never the real one.
        let dir = tmp("build-main");
        unsafe { std::env::set_var("OUT_DIR", &*dir) };
        unsafe { std::env::set_var(CHANNEL_VAR, "latest") };
        // The real LOCALAPPDATA cache must not get the fake zip; restored below.
        let local = std::env::var_os("LOCALAPPDATA");
        unsafe { std::env::set_var("LOCALAPPDATA", dir.join("local")) };
        built_craft(
            &dir.join("local").join("Saengharness").join(CACHE_DIR),
            EXE_BYTES,
        );
        build_main(
            &mut |url: &str| -> Result<Vec<u8>, String> {
                match url {
                    NPM_API => Ok(br#"{"version":"6.8.0"}"#.to_vec()),
                    _ => Ok(ZIP_BYTES.to_vec()),
                }
            },
            &mut |_, _, _| Err("test: no npm".to_owned()),
            "npm",
        );
        assert!(dir.join(ZIP_DIR).join("craft.zip").is_file());
        assert!(dir.join(CODE_FILE).is_file());
        unsafe { std::env::remove_var("OUT_DIR") };
        unsafe { std::env::remove_var(CHANNEL_VAR) };
        match local {
            Some(local) => unsafe { std::env::set_var("LOCALAPPDATA", local) },
            None => unsafe { std::env::remove_var("LOCALAPPDATA") },
        }
        assert!(
            dir.join("local")
                .join("Saengharness")
                .join(CACHE_DIR)
                .is_dir()
        );
    }

    #[test]
    fn build_with_no_out_dir_is_one_error() {
        let mut fetch = |_: &str| -> Result<Vec<u8>, String> { Err("x".to_owned()) };
        let err = build(None, None, false, &mut fetch, &mut |_, _, _| Ok(()), "npm").unwrap_err();
        assert_eq!(err, "OUT_DIR must be set");
    }

    /// The real npm run, exactly what `build.rs` holds (a `Command` inside this test span is
    /// scan-exempt; build.rs is outside every scanned code root).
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
        out.status
            .success()
            .then_some(())
            .ok_or_else(|| format!("npm install {spec} failed"))
    }

    #[test]
    fn npm_run_passes_the_prefix_and_the_spec_to_the_shim() {
        let dir = tmp("npm");
        // The shim's %3 is the --prefix value; the prefix holds a space on purpose.
        let shim = fake_npm(&dir, "7.7.7");
        let prefix = dir.join("prefix with space");
        run_npm(&shim, &prefix, "rea-agents@7.7.7").unwrap();
        assert!(
            prefix
                .join("node_modules/rea-agents/scripts/rea.mjs")
                .is_file()
        );
    }

    #[test]
    fn rea_reports_a_prefix_without_rea_mjs() {
        let out = tmp("rea-miss");
        // `cmd /c cmd-not-a-real-npm` fails: rea reports it, nothing is written.
        let cache = out.join("cache");
        let err = rea(&out, &cache, "6.8.0", &mut run_npm, "cmd-not-a-real-npm").unwrap_err();
        assert!(!out.join("rea.zip").exists(), "{err}");
    }

    #[test]
    fn rea_zips_the_whole_prefix_and_caches_by_version() {
        let dir = tmp("rea-ok");
        let shim = fake_npm(&dir, "6.8.0");
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let cache = dir.join("cache");
        let version = rea(&out, &cache, "6.8.0", &mut run_npm, &shim).unwrap();
        assert_eq!(version, "6.8.0");
        assert!(out.join("rea.zip").is_file());
        assert_eq!(
            std::fs::read_to_string(out.join("rea.version")).unwrap(),
            "6.8.0"
        );

        // A rerun with the same version never runs npm again.
        let mut no_npm_yet = |_: &str, _: &Path, _: &str| -> Result<(), String> {
            Err("npm must not run".to_owned())
        };
        let version = rea(&out, &cache, "6.8.0", &mut no_npm_yet, &shim).unwrap();
        assert_eq!(version, "6.8.0");

        // A fresh OUT_DIR takes the cached zip: npm is never run.
        let fresh = dir.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let mut no_npm = |_: &str, _: &Path, _: &str| -> Result<(), String> {
            Err("npm must not run".to_owned())
        };
        rea(&fresh, &cache, "6.8.0", &mut no_npm, &shim).unwrap();
        assert_eq!(
            std::fs::read(fresh.join("rea.zip")).unwrap(),
            std::fs::read(out.join("rea.zip")).unwrap()
        );
    }
}
