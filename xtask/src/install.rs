//! `cargo xtask install`: installs the release bot on this machine (Windows). Usage:
//! cargo xtask install [--dir <path>] [--config <file> | --new] [--replace-config]
//!   [--channel <id>] [--owner <id>] [--backend <key>] [--no-autostart] [--no-start] [--dry-run]
//!   [--prepare-root] [--no-tools] [--now]
//! First prepares the repo-root `config.toml` (created from `config.example.toml` when missing,
//! repaired, `crates/common/build.rs` touched); `--prepare-root` stops there (install.ps1 runs it
//! before its config step). Builds `cargo build --release -p saengharness --jobs 4` (the exe embeds that file;
//! a rustc out-of-memory build is retried once at `--jobs 2` and reported as such),
//! stages the build as `<dir>\saengharness.exe.new` when `<dir>\saengharness.exe` runs (the bot swaps
//! it in once no job runs, docs/update.md; `--now` = stop it and copy instead), else copies the exe in, seeds
//! `<dir>\config.toml` when absent or with `--replace-config` (old file backed up), applies the
//! edits, then starts the exe detached from a scrubbed env: with autostart on its boot creates the `Saengharness` onlogon
//! task (`/rl highest`, docs/tray.md). `install.ps1` (wizard) / `install.cmd` (UAC) at the repo
//! root drive this. Env `SAENGHARNESS_INSTALL_TOKEN` = Discord bot token to write (never printed).
//! The craft/REA tools are embedded in the exe itself (docs/craft.md#vendored-tools): the first
//! boot extracts them and points `[craft]` / `[rea] command` at the copies — no install step.
//! craft-anything is built from the repo's own `vendors/craft-anything-patched` first
//! (`cargo xtask craft-build`, owner 2026-11-17; was the pinned upstream release 2026-11-16):
//! the install asks no release API and nothing is downloaded for craft. rust-anything is the pinned
//! upstream release zip `crates/bot/build.rs` downloads (owner 2026-12-04): no install step.
//! Exit: 0 installed; 2 on a usage, build, copy or start error (one line).

use crate::{test_bot, util};
use common::config::repair;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// Detail for the install.ps1 debug log (`install: debug: ` lines stay off its console).
fn debug(text: impl std::fmt::Display) {
    println!("install: debug: {text}");
}

const EXE: &str = "saengharness.exe";
pub(crate) const CONFIG: &str = "config.toml";
pub(crate) const EXAMPLE: &str = "config.example.toml";
pub(crate) const DIR_NAME: &str = "Saengharness";
const ICON: &str = "assets/Lara2.ico";
/// The `include_bytes!` of [`ICON`].
const ICON_USER: &str = "crates/bot/src/tray.rs";
pub(crate) const TOKEN_ENV: &str = "SAENGHARNESS_INSTALL_TOKEN";
/// Cargo jobs of the release build. One per core runs rustc out of memory on a machine that is
/// busy with something else (2026-11-21: `memory allocation of 2359312 bytes failed` while
/// `llama-server` held 22 GB of a 49.8 GB commit limit); 4 keeps a cold build near its old wall
/// time with room for the rest of the machine. Raise only with evidence.
const BUILD_JOBS: &str = "4";
/// Jobs of the retry after an out-of-memory build (the 2026-11-21 install passed at 2).
const RETRY_JOBS: &str = "2";
const USAGE: &str = "usage: cargo xtask install [--dir <path>] [--config <file> | --new] \
                     [--replace-config] [--channel <id>] [--owner <id>] [--backend <key>] \
                     [--no-autostart] [--no-start] [--dry-run] [--prepare-root] [--now]";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Options {
    pub(crate) dir: Option<PathBuf>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) new: bool,
    pub(crate) replace: bool,
    pub(crate) channel: Option<String>,
    pub(crate) owner: Option<String>,
    pub(crate) backend: Option<String>,
    pub(crate) autostart: bool,
    pub(crate) start: bool,
    pub(crate) dry_run: bool,
    prepare_root: bool,
    /// Stop a running bot and copy over it (the pre-2026-11-09 path) instead of staging.
    now: bool,
}

pub(crate) fn digits(flag: &str, value: &str) -> Result<String, String> {
    let value = value.trim();
    match !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        true => Ok(value.to_owned()),
        false => Err(format!("{flag} needs digits only, got {value:?}")),
    }
}

pub(crate) fn parse(args: &[String]) -> Result<Options, String> {
    let mut opts = Options {
        dir: None,
        config: None,
        new: false,
        replace: false,
        channel: None,
        owner: None,
        backend: None,
        autostart: true,
        start: true,
        dry_run: false,
        prepare_root: false,
        now: false,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dir" => opts.dir = Some(util::value(&mut it, arg)?.into()),
            "--config" => opts.config = Some(util::value(&mut it, arg)?.into()),
            "--new" => opts.new = true,
            "--replace-config" => opts.replace = true,
            "--channel" => opts.channel = Some(digits(arg, util::value(&mut it, arg)?)?),
            "--owner" => opts.owner = Some(digits(arg, util::value(&mut it, arg)?)?),
            "--backend" => {
                let key = util::value(&mut it, arg)?.trim().to_lowercase();
                if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                    return Err(format!("--backend needs a backend key, got {key:?}"));
                }
                opts.backend = Some(key);
            }
            "--no-autostart" => opts.autostart = false,
            "--no-start" => opts.start = false,
            "--dry-run" => opts.dry_run = true,
            "--prepare-root" => opts.prepare_root = true,
            "--now" => opts.now = true,
            _ => return Err(format!("unknown option {arg:?}; {USAGE}")),
        }
    }
    if opts.new && opts.config.is_some() {
        return Err(format!("--new and --config exclude each other; {USAGE}"));
    }
    Ok(opts)
}

/// `(section, key, value)` to write; `""` = top-level key. The token comes from the env.
pub(crate) fn edits(
    opts: &Options,
    token: Option<String>,
) -> Vec<(&'static str, &'static str, String)> {
    let mut out = vec![(
        "saengharness",
        "autostart",
        if opts.autostart { "true" } else { "" }.to_owned(),
    )];
    let top = [
        ("DISCORD_BOT_TOKEN", token.filter(|t| !t.trim().is_empty())),
        ("DISCORD_CHANNEL_ID", opts.channel.clone()),
        ("DISCORD_OWNER_ID", opts.owner.clone()),
    ];
    out.extend(
        top.into_iter()
            .filter_map(|(key, value)| Some(("", key, value?.trim().to_owned()))),
    );
    if let Some(backend) = &opts.backend {
        out.push(("saengharness", "backend", backend.clone()));
    }
    out
}

/// Line range `[start, end)` of `section`'s keys (`""` = before the first header), or `None`.
fn region(lines: &[String], section: &str) -> Option<(usize, usize)> {
    let is_header = |l: &String| l.trim_start().starts_with('[');
    let start = match section {
        "" => 0,
        _ => {
            let header = format!("[{section}]");
            lines.iter().position(|l| l.trim() == header)? + 1
        }
    };
    let end = lines[start..]
        .iter()
        .position(is_header)
        .map_or(lines.len(), |i| start + i);
    Some((start, end))
}

fn key_line(lines: &[String], (start, end): (usize, usize), key: &str) -> Option<usize> {
    lines[start..end]
        .iter()
        .position(|l| {
            l.split_once('=')
                .is_some_and(|(name, _)| name.trim() == key)
        })
        .map(|i| start + i)
}

/// `key = "value"` under `[section]` (`""` = top level): replaced in place, else added first in
/// the section, else the section is appended. Keeps every other line and the file's line ending.
fn set_key(text: &str, section: &str, key: &str, value: &str) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let quoted = value.replace('\\', "\\\\").replace('"', "\\\"");
    let entry = format!("{key} = \"{quoted}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let Some(range) = region(&lines, section) else {
        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.extend([format!("[{section}]"), entry]);
        return lines.join(eol) + eol;
    };
    match key_line(&lines, range, key) {
        Some(i) => lines[i] = entry,
        None => lines.insert(range.0, entry),
    }
    lines.join(eol) + eol
}

/// `config` with every edit set.
pub(crate) fn apply(config: &str, edits: &[(&str, &str, String)]) -> String {
    edits
        .iter()
        .fold(config.to_owned(), |text, (section, key, value)| {
            set_key(&text, section, key, value)
        })
}

/// Linux runs `install_linux` (systemd --user); Windows the steps below; any other OS is refused.
pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    #[cfg(target_os = "linux")]
    return crate::install_linux::run(root, args);
    #[cfg(not(target_os = "linux"))]
    run_windows(root, args)
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn run_windows(root: &Path, args: &[String]) -> Result<i32, String> {
    let opts = parse(args)?;
    if !cfg!(windows) {
        return Err(
            "supported OSes: Windows (Task Scheduler + UAC) and Linux (systemd --user)".into(),
        );
    }
    prepare_root(root, opts.dry_run)?;
    if opts.prepare_root {
        return Ok(0);
    }
    let dir = match &opts.dir {
        Some(dir) => dir.clone(),
        None => std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join(DIR_NAME))
            .ok_or("LOCALAPPDATA unset; pass --dir <path>")?,
    };
    let source = match (&opts.config, opts.new) {
        (Some(file), _) => file.clone(),
        (None, true) => root.join(EXAMPLE),
        (None, false) => root.join(CONFIG),
    };
    let built = test_bot::target_dir(root).join("release").join(EXE);
    let exe = dir.join(EXE);
    let config = dir.join(CONFIG);
    let seed = opts.replace || !config.is_file();
    // A dry run leaves a missing root config to be created by the real run.
    let pending = opts.dry_run && source == root.join(CONFIG) && root.join(EXAMPLE).is_file();
    if seed && !source.is_file() && !pending {
        return Err(format!(
            "{} missing: pass --config <file> or --new",
            source.display()
        ));
    }
    let edits = edits(&opts, std::env::var(TOKEN_ENV).ok());
    debug(format_args!(
        "plan: dir={} exe={} built={} source={} seed={seed} replace={} \
         autostart={} start={} dry_run={} now={} edits=[{}]",
        dir.display(),
        exe.display(),
        built.display(),
        source.display(),
        opts.replace,
        opts.autostart,
        opts.start,
        opts.dry_run,
        opts.now,
        edits
            .iter()
            .map(|(section, key, value)| shown(section, key, value))
            .collect::<Vec<_>>()
            .join("; ")
    ));
    if opts.dry_run {
        println!("would build: cargo xtask craft-build (vendors/craft-anything-patched)");
        println!("would build: cargo build --release -p saengharness --jobs {BUILD_JOBS}");
        match !opts.now && running(&exe)? {
            true => println!(
                "would stage: {} -> {}",
                built.display(),
                staged(&exe).display()
            ),
            false => {
                println!("would stop: running {}", exe.display());
                println!("would copy: {} -> {}", built.display(), exe.display());
            }
        }
        match seed {
            true => println!("would seed: {} -> {}", source.display(), config.display()),
            false => println!("would keep: {}", config.display()),
        }
        for (section, key, value) in &edits {
            println!("would set: {}", shown(section, key, value));
        }
        if opts.start {
            println!("would start: {}", exe.display());
        }
        return Ok(0);
    }
    crate::craft_build::run(root, &[])?;
    println!(
        "{}",
        build_line(test_bot::target_dir(root).join("release").exists())
    );
    build_release(root)?;
    if !embeds_icon(root, &built)? {
        println!(
            "install: warn: built exe lacks the current {ICON} (copied in with an older mtime); rebuilding"
        );
        touch(&root.join(ICON_USER)).map_err(|e| format!("touch {ICON_USER}: {e}"))?;
        build_release(root)?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Decided once: a bot started between here and the copy is today's race, unchanged.
    let stage_it = !opts.now && running(&exe)?;
    if !stage_it {
        let bytes = replace_exe(&built, &exe, COPY_ATTEMPTS, COPY_WAIT)?;
        debug(format_args!("copy: {bytes} bytes {}", built.display()));
        println!("install: copied {}", exe.display());
        clear_stage(&exe);
    }
    let config_text = match seed {
        true => {
            backup(&config)?;
            let old = config.is_file().then(|| util::read(&config)).transpose()?;
            seed_text(old.as_deref(), &util::read(&source)?)?
        }
        false => util::read(&config)?,
    };
    write(&config, &apply(&config_text, &edits))?;
    println!(
        "install: {} {} (autostart {})",
        if seed { "seeded" } else { "kept" },
        config.display(),
        if opts.autostart { "on" } else { "off" }
    );
    for (section, key, value) in &edits {
        println!("install: set {}", shown(section, key, value));
    }
    if stage_it {
        // After the config: the bot may swap and reboot the moment `.new` lands.
        let bytes = stage(&built, &exe)?;
        debug(format_args!("stage: {bytes} bytes {}", built.display()));
        println!(
            "install: update staged {}; the running bot swaps it in when no job runs \
             (docs/update.md; --now stops it instead)",
            staged(&exe).display()
        );
        return Ok(0);
    }
    if opts.start {
        start(&exe, &dir)?;
        println!(
            "install: started {}; check: schtasks /query /tn Saengharness",
            exe.display()
        );
    }
    Ok(0)
}

/// The seed text: `source` with the runtime picks of the replaced installed file (`old`) carried
/// over (`common::config::picks::carry`, owner 2026-11-01: every reinstall from the saved
/// `Config` answer reset the dashboard picks). One line per pick carried or skipped, names only.
/// A file either side cannot parse carries nothing (warn): the replace may be the owner's fix.
pub(crate) fn seed_text(old: Option<&str>, source: &str) -> Result<String, String> {
    let Some(old) = old else {
        return Ok(source.to_owned());
    };
    let (text, report) = match common::config::picks::carry(old, source) {
        Ok(done) => done,
        Err(e) => {
            println!("install: warn: picks not carried: {e}");
            return Ok(source.to_owned());
        }
    };
    for name in &report.carried {
        println!("install: kept pick {name}");
    }
    for (name, reason) in &report.skipped {
        println!("install: dropped pick {name} ({reason})");
    }
    debug(format_args!(
        "picks: carried={} skipped={}",
        report.carried.len(),
        report.skipped.len()
    ));
    Ok(text)
}

/// `[section] key = "value"` for output; the token never shows.
pub(crate) fn shown(section: &str, key: &str, value: &str) -> String {
    let value = match key {
        "DISCORD_BOT_TOKEN" => "(hidden)".to_owned(),
        _ => format!("{value:?}"),
    };
    match section {
        "" => format!("{key} = {value}"),
        _ => format!("[{section}] {key} = {value}"),
    }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The build's download cache, shared with `crates/bot/build.rs` (`vendored_build::cache_dir`):
/// `%LOCALAPPDATA%\Saengharness\vendored-cache` (docs/craft.md#vendored-tools).
pub(crate) fn vendored_cache() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| {
            PathBuf::from(base)
                .join("Saengharness")
                .join("vendored-cache")
        })
        .ok_or_else(|| "LOCALAPPDATA unset; pass --cache <dir>".to_owned())
}

/// The rustc out-of-memory line of a failed build (`memory allocation of N bytes failed`, or
/// `failed to allocate`): 2026-11-21's install failure, whose console line said only
/// `error: could not compile \`harness\` (lib)`.
pub(crate) fn out_of_memory(out: &str) -> Option<&str> {
    out.lines()
        .map(str::trim)
        .find(|l| l.contains("memory allocation of") || l.contains("failed to allocate"))
}

/// One-line cause of a failed build: an OOM names the memory, else cargo's first `error` line.
pub(crate) fn failure_reason(out: &str) -> String {
    match out_of_memory(out) {
        Some(line) => format!(
            "rustc ran out of memory ({line}); close memory-hungry apps and rerun the install"
        ),
        None => util::first_error(out).to_owned(),
    }
}

/// Env var `crates/bot/build.rs` reruns on (`bot::vendored_build::STAMP_VAR`; xtask cannot
/// depend on `bot`): a new value per install re-resolves the latest vendored tool releases.
pub(crate) const VENDOR_STAMP_VAR: &str = "SAENGHARNESS_VENDOR_STAMP";

/// The env every install's bot build gets: [`VENDOR_STAMP_VAR`] = `secs` (now, unix seconds).
pub(crate) fn build_env(secs: u64) -> (&'static str, String) {
    (VENDOR_STAMP_VAR, secs.to_string())
}

/// Env the install build also gets (Cargo.toml `[profile.release]` stays unchanged, so other
/// release builds are unaffected). Measured 2026-12-11 (16 cores, 32 GB, `--jobs 4`) with a fresh
/// vendor stamp: off = 4m37s (bot unit 240 s of 277 s); on = first build 9m03s (one time), then
/// bot-only rebuilds 43-68 s; a touched `crates/common/build.rs` (root config changed) ~5 min.
pub(crate) const INCREMENTAL_ENV: (&str, &str) = ("CARGO_PROFILE_RELEASE_INCREMENTAL", "true");

/// Unix seconds now (0 on a clock before 1970).
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `SAENGHARNESS_VENDOR_STAMP=<now> cargo build --release -p saengharness --jobs <jobs>`.
fn run_build(root: &Path, jobs: &str) -> Result<(bool, String), String> {
    let build = ["build", "--release", "-p", "saengharness", "--jobs", jobs].map(String::from);
    let (key, value) = build_env(now_secs());
    util::cargo_merged_env(&build, root, &[(key, &value), INCREMENTAL_ENV])
}

/// One `cargo: ` install-log line per output line (`install.ps1` keeps `debug:` off its console).
fn log_cargo(out: &str) {
    out.lines()
        .for_each(|line| debug(format_args!("cargo: {line}")));
}

/// `cargo build --release -p saengharness --jobs <BUILD_JOBS>` (the vendored craft CLI built by
/// `craft_build` first). A rustc OOM is retried once at [`RETRY_JOBS`]: the job count is the
/// only lever on rustc's peak memory.
fn build_release(root: &Path) -> Result<(), String> {
    build_ladder(|jobs| run_build(root, jobs))
}

/// The build ladder: `run` is called with the job count, and a rustc OOM retries once at
/// [`RETRY_JOBS`]. Split out so tests drive the retry without a real rustc.
fn build_ladder(mut run: impl FnMut(&str) -> Result<(bool, String), String>) -> Result<(), String> {
    let began = Instant::now();
    let (ok, out) = run(BUILD_JOBS)?;
    log_cargo(&out);
    let (ok, out) = match ok || out_of_memory(&out).is_none() {
        true => (ok, out),
        false => {
            println!(
                "install: rustc ran out of memory; retrying the build with --jobs {RETRY_JOBS}"
            );
            debug(format_args!(
                "build retry: jobs {BUILD_JOBS} -> {RETRY_JOBS} after an out-of-memory build"
            ));
            let (retry_ok, retry_out) = run(RETRY_JOBS)?;
            log_cargo(&retry_out);
            (retry_ok, retry_out)
        }
    };
    if !ok {
        return Err(format!("build failed: {}", failure_reason(&out)));
    }
    debug(format_args!(
        "build ok in {}s ({} output lines)",
        began.elapsed().as_secs(),
        out.lines().count()
    ));
    Ok(())
}

/// Cargo rebuilds on mtimes only: the tray icon copied in with its old mtime kept the previous
/// icon in the exe (confirmed 2026-10-24), so check the built bytes.
fn embeds_icon(root: &Path, built: &Path) -> Result<bool, String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (icon, exe) = (read(&root.join(ICON))?, read(built)?);
    let found = contains(&exe, &icon);
    debug(format_args!(
        "embed: {ICON} ({} bytes) in exe = {found}",
        icon.len()
    ));
    Ok(found)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn touch(path: &Path) -> std::io::Result<()> {
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()))
}

/// `<file>.bak-<unix seconds>` before a replace; nothing when the file is absent.
pub(crate) fn backup(file: &Path) -> Result<(), String> {
    if !file.is_file() {
        return Ok(());
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".bak-{stamp}"));
    std::fs::copy(file, &name)
        .map(drop)
        .map_err(|e| format!("backup {}: {e}", file.display()))?;
    println!("install: backup {}", Path::new(&name).display());
    Ok(())
}

/// Cold build takes ~10 min; with a `target/release` dir it is incremental.
fn build_line(release_exists: bool) -> &'static str {
    if release_exists {
        "install: building release (incremental, usually about 1 min, no output until it ends)"
    } else {
        "install: building release (cold build ~10 min, no output until it ends)"
    }
}

/// Root `config.toml` before every build (owner, 2026-10-25): created from the example when
/// missing, repaired against the example on disk (not the copy this xtask embedded), then
/// `crates/common/build.rs` touched so the build embeds it, even when the installed config is
/// kept (`build.rs` watches a root config only when it existed at the last build, and cargo
/// rebuilds on mtimes only). No touch when the last release build embedded these exact bytes:
/// a touch rebuilds `common` and every dependent (~10 min). A broken root config stops the
/// install.
/// The root config line after repair: `complete <file>`, else `repaired <file> (renamed <n>:
/// <old -> new>; added <n>: <keys>)`, each part only when it has entries.
fn repair_line(config: &Path, changes: &[String]) -> String {
    let (renamed, added): (Vec<&String>, Vec<&String>) =
        changes.iter().partition(|c| repair::is_rename(c));
    let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    let parts: Vec<String> = [("renamed", &renamed), ("added", &added)]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(what, v)| format!("{what} {}: {}", v.len(), join(v)))
        .collect();
    match parts.as_slice() {
        [] => format!("complete {}", config.display()),
        _ => format!("repaired {} ({})", config.display(), parts.join("; ")),
    }
}

pub(crate) fn prepare_root(root: &Path, dry_run: bool) -> Result<(), String> {
    let (config, example) = (root.join(CONFIG), root.join(EXAMPLE));
    let build_rs = root.join("crates").join("common").join("build.rs");
    if dry_run {
        if !config.is_file() {
            println!(
                "would create: {} -> {}",
                example.display(),
                config.display()
            );
        }
        println!("would repair: {}", config.display());
        println!(
            "would embed: touch {} unless the last build embedded this config",
            build_rs.display()
        );
        return Ok(());
    }
    if !config.is_file() {
        std::fs::copy(&example, &config)
            .map_err(|e| format!("create {} from {EXAMPLE}: {e}", config.display()))?;
        println!(
            "install: root config: created {} from {EXAMPLE}",
            config.display()
        );
    }
    let defaults = util::read(&example)?;
    let embedded = repair::Embedded {
        config: None,
        example: &defaults,
    };
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let changes = repair::repair(&config, &embedded, &repair::stamp(secs))
        .map_err(|e| format!("root config: {e}"))?;
    println!("install: root config: {}", repair_line(&config, &changes));
    if std::fs::read(&config).ok() == last_embedded(root) {
        debug(format_args!(
            "embed: root config unchanged since the last build; {} not touched",
            build_rs.display()
        ));
        return Ok(());
    }
    touch(&build_rs).map_err(|e| format!("touch {}: {e}", build_rs.display()))?;
    debug(format_args!(
        "embed: touched {} so the build embeds the root config",
        build_rs.display()
    ));
    Ok(())
}

/// Root config bytes the newest release build embedded: `common`'s `OUT_DIR/config.toml`, the
/// out dir picked by newest `embedded_config.rs`. `None` when that build embedded none (a stale
/// copy can stay in `OUT_DIR`) or no release build exists, so the caller touches `build.rs`.
fn last_embedded(root: &Path) -> Option<Vec<u8>> {
    let build = test_bot::target_dir(root).join("release").join("build");
    let dirs = |p: &Path| {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .filter_map(Result::ok) // silent-ok: no readable copy = touch build.rs (safe rebuild)
            .collect::<Vec<_>>()
    };
    // Old cargo layout `build/common-<hash>/out`, new layout (1.100) `build/common/<hash>/out`.
    let mut cands: Vec<PathBuf> = dirs(&build)
        .into_iter()
        .filter(|e| e.file_name().to_string_lossy().starts_with("common-"))
        .map(|e| e.path())
        .collect();
    cands.extend(dirs(&build.join("common")).into_iter().map(|e| e.path()));
    let (_, out) = cands
        .into_iter()
        .filter_map(|dir| {
            let out = dir.join("out");
            let time = std::fs::metadata(out.join("embedded_config.rs"))
                .ok()? // silent-ok: no readable copy = touch build.rs (safe rebuild)
                .modified()
                .ok()?; // silent-ok: no readable copy = touch build.rs (safe rebuild)
            Some((time, out))
        })
        .max_by_key(|(time, _)| *time)?;
    let code = std::fs::read_to_string(out.join("embedded_config.rs")).ok()?; // silent-ok: no readable copy = touch build.rs (safe rebuild)
    if !code.contains("Some(") {
        return None;
    }
    std::fs::read(out.join(CONFIG)).ok()
}

/// Stops every process whose image is exactly `exe` (the installed bot and its `mcp`/`hook`
/// children), never a `saengharness.exe` elsewhere (test bot, debug runs). Abrupt: the next start
/// reclaims the dead instance's lock. ponytail: no graceful tray Exit; add an IPC exit if a kill
/// ever loses data.
fn stop(exe: &Path) -> Result<(), String> {
    if !exe.is_file() {
        debug(format_args!(
            "stop: {} absent, nothing to stop",
            exe.display()
        ));
        return Ok(());
    }
    // No match leaves `$?` false and `-Command` would exit 1: real failures throw, else exit 0.
    let script = "$ErrorActionPreference = 'Stop'; \
                  $p = Get-Process saengharness -ErrorAction SilentlyContinue | \
                  Where-Object { $_.Path -eq $env:SAENGHARNESS_INSTALL_EXE }; \
                  if ($p) { $p | Stop-Process -Force; $p | Wait-Process -Timeout 15 }; \
                  'stopped pids: ' + (@($p.Id) -join ','); exit 0";
    let out = std::process::Command::new(powershell())
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("SAENGHARNESS_INSTALL_EXE", exe)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    let status = out.status;
    debug(format_args!(
        "stop: {status} {} {}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    ));
    match status.success() {
        true => Ok(()),
        false => Err(format!(
            "could not stop {} ({status}); exit it from the tray",
            exe.display()
        )),
    }
}

const COPY_ATTEMPTS: u32 = 30;
const COPY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Stops the installed bot, then overwrites its exe. The file can stay locked after the process
/// has exited (`os error 32`, install log 2026-11-02), so a sharing violation stops and copies
/// again; `stop` every try also catches a child spawned after the previous listing.
fn replace_exe(
    built: &Path,
    exe: &Path,
    attempts: u32,
    wait: std::time::Duration,
) -> Result<u64, String> {
    let mut attempt = 1;
    loop {
        stop(exe)?;
        match std::fs::copy(built, exe) {
            Ok(bytes) => return Ok(bytes),
            Err(e) if e.raw_os_error() != Some(32) => {
                return Err(format!("copy {}: {e}", exe.display()));
            }
            Err(e) if attempt >= attempts => {
                return Err(format!(
                    "copy {}: still in use after {attempts} tries: {e}",
                    exe.display()
                ));
            }
            Err(e) => {
                println!(
                    "install: warn: {} in use, retry {attempt}: {e}",
                    exe.display()
                );
                std::thread::sleep(wait);
                attempt += 1;
            }
        }
    }
}

/// `<exe>.new`: a build waiting for the running bot to swap it in (docs/update.md).
fn staged(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".new");
    PathBuf::from(name)
}

/// Copies `built` to `<exe>.new` through a `.tmp` + rename, so the bot never sees half a file;
/// replaces an earlier staged build (repeated installs: the newest wins). The bytes copied.
fn stage(built: &Path, exe: &Path) -> Result<u64, String> {
    let new = staged(exe);
    let mut tmp = new.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let bytes = std::fs::copy(built, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort cleanup; the error below names the cause
        format!("stage {} -> {}: {e}", built.display(), tmp.display())
    })?;
    std::fs::rename(&tmp, &new).map_err(|e| {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort cleanup; the error below names the cause
        format!("stage {} -> {}: {e}", tmp.display(), new.display())
    })?;
    Ok(bytes)
}

/// Drops a staged build a plain copy made stale (the bot would swap an older build back in).
fn clear_stage(exe: &Path) {
    let new = staged(exe);
    match std::fs::remove_file(&new) {
        Ok(()) => debug(format_args!("stage: removed stale {}", new.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => println!("install: warn: stale {} not removed: {e}", new.display()),
    }
}

/// Whether a process runs exactly `exe` (the [`stop`] match, without stopping it).
fn running(exe: &Path) -> Result<bool, String> {
    if !exe.is_file() {
        return Ok(false);
    }
    let script = "$p = Get-Process saengharness -ErrorAction SilentlyContinue | \
                  Where-Object { $_.Path -eq $env:SAENGHARNESS_INSTALL_EXE }; \
                  'running=' + @($p).Count; exit 0";
    let out = std::process::Command::new(powershell())
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("SAENGHARNESS_INSTALL_EXE", exe)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    debug(format_args!("running: {} {}", out.status, text.trim()));
    match text.trim().strip_prefix("running=").map(str::parse::<u32>) {
        Some(Ok(n)) => Ok(n > 0),
        _ => Err(format!(
            "could not tell whether {} runs ({}): {}",
            exe.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

fn powershell() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Detached (outlives the installer's console), env scrubbed like the test bot so a parent's
/// `DISCORD_*` or API keys never beat the installed config.
fn start(exe: &Path, dir: &Path) -> Result<(), String> {
    let line = format!("\"{}\"", exe.display());
    let env = test_bot::scrub_env(std::env::vars_os(), dir);
    let pid = detach(&line, Some(dir), Some(&env))
        .map_err(|e| format!("start {}: {e}", exe.display()))?;
    debug(format_args!("start: pid {pid} cwd {}", dir.display()));
    Ok(())
}

/// Starts `cmd_line` (program found like a shell would) off this console and inherits none of
/// our handles; returns the pid. `env`: the whole environment (`None` = ours). Rust's spawn always
/// inherits every inheritable handle, and xtask holds install.ps1's output pipe more than once
/// (its std handles plus the inheritable duplicates cargo's `Stdio::inherit` makes), so clearing
/// the std handles' inherit flag still let the bot keep the pipe open: the wizard hung after
/// "started" for the bot's whole life (confirmed 2026-10-24, twice). `bInheritHandles = FALSE`
/// closes every path; the bot gets no std handles, like a GUI start.
#[cfg(windows)]
fn detach(
    cmd_line: &str,
    dir: Option<&Path>,
    env: Option<&[(std::ffi::OsString, std::ffi::OsString)]>,
) -> std::io::Result<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let mut line = wide(cmd_line.as_ref());
    let dir = dir.map(|d| wide(d.as_os_str()));
    let block = env.map(|vars| {
        let mut b: Vec<u16> = Vec::new();
        for (k, v) in vars {
            b.extend(k.encode_wide());
            b.push(u16::from(b'='));
            b.extend(v.encode_wide());
            b.push(0);
        }
        b.push(0);
        b
    });
    // SAFETY: zeroed POD structs; every pointer outlives the call; both returned handles closed.
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut create = |flags| {
            CreateProcessW(
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
                block
                    .as_ref()
                    .map_or(std::ptr::null(), |b| b.as_ptr().cast()),
                dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
                &si,
                &mut pi,
            ) != 0
        };
        // Out of the installer's job: a kill-on-close job (the wizard's terminal) would take the
        // bot down when that window closes (docs/process.md). A job that denies breakaway
        // fails the call with access denied; then start inside it.
        if !create(CREATE_BREAKAWAY_FROM_JOB) {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(5) {
                return Err(error);
            }
            debug(format_args!(
                "start: breakaway denied; started inside the job"
            ));
            if !create(0) {
                return Err(std::io::Error::last_os_error());
            }
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Ok(pi.dwProcessId)
    }
}

/// Non-Windows: plain detached spawn (the install task refuses there; kept so xtask builds).
#[cfg(not(windows))]
fn detach(
    cmd_line: &str,
    dir: Option<&Path>,
    env: Option<&[(std::ffi::OsString, std::ffi::OsString)]>,
) -> std::io::Result<u32> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", cmd_line])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    if let Some(vars) = env {
        cmd.env_clear().envs(vars.iter().cloned());
    }
    Ok(cmd.spawn()?.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ladder: a rustc OOM retries once at `--jobs 2`, anything else fails at once.
    #[test]
    fn a_rustc_oom_retries_once_at_two_jobs_and_a_plain_error_does_not_retry() {
        let calls = std::cell::RefCell::new(Vec::new());
        let oom =
            "memory allocation of 2359312 bytes failed\nerror: could not compile `harness` (lib)";
        let first = std::cell::Cell::new(true);
        let ok = build_ladder(|jobs| {
            calls.borrow_mut().push(jobs.to_owned());
            let passed = !first.replace(false);
            Ok((
                passed,
                match passed {
                    true => format!("ok at {jobs}"),
                    false => oom.to_owned(),
                },
            ))
        });
        assert!(ok.is_ok(), "{ok:?}");
        assert_eq!(*calls.borrow(), [BUILD_JOBS, RETRY_JOBS]);

        let calls = std::cell::RefCell::new(Vec::new());
        let err = build_ladder(|jobs| {
            calls.borrow_mut().push(jobs.to_owned());
            Ok((false, oom.to_owned()))
        });
        let err = err.unwrap_err();
        assert!(err.contains("rustc ran out of memory"), "{err}");
        assert_eq!(*calls.borrow(), [BUILD_JOBS, RETRY_JOBS], "{err}");

        let calls = std::cell::RefCell::new(Vec::new());
        let err = build_ladder(|jobs| {
            calls.borrow_mut().push(jobs.to_owned());
            Ok((false, "error[E0308]: mismatched types".to_owned()))
        });
        assert!(
            err.unwrap_err().contains("error[E0308]"),
            "no retry, plain error"
        );
        assert_eq!(*calls.borrow(), [BUILD_JOBS]);
    }

    /// 2026-11-21: a real install died of rustc OOM and the console said only "could not compile".
    #[test]
    fn a_failed_build_names_an_out_of_memory_rustc() {
        let oom = "   Compiling harness v0.1.0\n\
                   memory allocation of 2359312 bytes failed\n\
                   stack backtrace:\n\
                   error: could not compile `harness` (lib)\n";
        assert_eq!(
            out_of_memory(oom),
            Some("memory allocation of 2359312 bytes failed")
        );
        assert!(
            failure_reason(oom).starts_with("rustc ran out of memory (memory allocation of"),
            "{}",
            failure_reason(oom)
        );
        let plain = "   Compiling harness v0.1.0\n\
                     error[E0308]: mismatched types\n\
                     error: could not compile `harness` (lib)\n";
        assert_eq!(out_of_memory(plain), None);
        assert_eq!(failure_reason(plain), util::first_error(plain));
        assert!(
            failure_reason(plain).starts_with("error[E0308]"),
            "{}",
            failure_reason(plain)
        );
    }

    /// install.ps1 reads xtask's output through a pipe until EOF: a detached child holding that
    /// pipe hung the wizard after "started" for the bot's whole life. Self-exec: the probe run
    /// detaches a 30 s sleeper while its stdout is this test's pipe, prints its pid and returns.
    #[test]
    fn contains_finds_the_icon_bytes_only_when_whole() {
        assert!(contains(b"exe ICON exe", b"ICON"));
        assert!(!contains(b"exe ICO", b"ICON"));
        assert!(!contains(b"exe", b""));
    }

    /// Owner 2026-11-01: a reinstall from the saved `Config` answer reset the dashboard picks.
    #[test]
    fn a_seed_carries_the_installed_picks_and_a_first_install_takes_the_source() {
        let source = "[anvil]\ndefault_profile = \"\"\n[provider_p]\nbase_url = \"http://h\"\n\
                      [profile_a]\nprovider = \"p\"\nmodel = \"m\"\n";
        assert_eq!(seed_text(None, source).unwrap(), source);
        let old = "[harness]\ndefault_profile = \"a\"\n[profile_a]\neffort = \"high\"\n\
                   [profile_b]\neffort = \"low\"\n";
        let text = seed_text(Some(old), source).unwrap();
        assert!(text.contains("default_profile = \"a\""), "{text}");
        assert!(text.contains("effort = \"high\""), "{text}");
        assert!(!text.contains("profile_b"), "a removed profile stays gone");
        assert_eq!(
            seed_text(Some("[x"), source).unwrap(),
            source,
            "broken: plain seed"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_detached_child_does_not_hold_the_callers_output_pipe() {
        // Two hops like install.ps1 -> cargo -> xtask: the middle hop inherits its stdout, so
        // the probe holds that pipe twice (its std handle and Rust's inheritable duplicate).
        const PROBE: &str = "XTASK_DETACH_PROBE";
        let me = || {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args([
                "--exact",
                "install::tests::a_detached_child_does_not_hold_the_callers_output_pipe",
                "--nocapture",
            ]);
            c
        };
        match std::env::var(PROBE).as_deref() {
            Ok("middle") => {
                me().env(PROBE, "probe").status().unwrap();
                return;
            }
            Ok(_) => {
                let pid = detach("ping -n 30 -w 1000 127.0.0.1", None, None).unwrap();
                println!("sleeper pid {pid}");
                return;
            }
            Err(_) => {}
        }
        let began = Instant::now();
        let out = me().env(PROBE, "middle").output().unwrap();
        let waited = began.elapsed();
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(pid) = text
            .split("sleeper pid ")
            .nth(1)
            .and_then(|t| t.split_whitespace().next())
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", pid])
                .output();
        }
        assert!(out.status.success(), "{text}");
        assert!(text.contains("sleeper pid "), "sleeper not started: {text}");
        assert!(
            waited < std::time::Duration::from_secs(15),
            "output pipe held {}s by the detached child",
            waited.as_secs()
        );
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// Owner 2026-12-09: every install's bot build carries a fresh vendor stamp, so build.rs
    /// reruns and re-resolves the latest vendored tool releases.
    #[test]
    fn install_build_env_carries_the_vendor_stamp() {
        assert_eq!(
            build_env(1_765_000_000),
            ("SAENGHARNESS_VENDOR_STAMP", "1765000000".to_owned())
        );
        assert_eq!(
            INCREMENTAL_ENV,
            ("CARGO_PROFILE_RELEASE_INCREMENTAL", "true")
        );
        assert!(now_secs() > 1_700_000_000);
    }

    #[test]
    fn build_line_depends_on_existing_release_dir() {
        assert!(build_line(false).starts_with("install: building release (cold build ~10 min"));
        assert!(
            build_line(true)
                .starts_with("install: building release (incremental, usually about 1 min")
        );
    }

    #[test]
    fn repair_line_names_renames_apart_from_added_keys() {
        let c = Path::new("config.toml");
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(repair_line(c, &[]), "complete config.toml");
        assert_eq!(
            repair_line(c, &s(&["azdo.pat", "TOP"])),
            "repaired config.toml (added 2: azdo.pat, TOP)"
        );
        assert_eq!(
            repair_line(c, &s(&["[harness] -> [anvil]"])),
            "repaired config.toml (renamed 1: [harness] -> [anvil])"
        );
        assert_eq!(
            repair_line(c, &s(&["[harness] -> [anvil]", "anvil.vision"])),
            "repaired config.toml (renamed 1: [harness] -> [anvil]; added 1: anvil.vision)"
        );
    }

    #[test]
    fn prepare_root_creates_repairs_and_touches_the_embed_only_when_changed() {
        let root = std::env::temp_dir().join(format!("xtask-prepare-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let build_rs = root.join("crates").join("common").join("build.rs");
        std::fs::create_dir_all(build_rs.parent().unwrap()).unwrap();
        std::fs::write(&build_rs, "").unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(3600);
        let set_old = || {
            std::fs::File::options()
                .write(true)
                .open(&build_rs)
                .and_then(|f| f.set_modified(old))
                .unwrap()
        };
        set_old();
        let touched = || std::fs::metadata(&build_rs).unwrap().modified().unwrap() > old;
        let example = "TOP = \"a\"\n\n[saengharness]\nctx = true\n";
        std::fs::write(root.join(EXAMPLE), example).unwrap();
        let config = root.join(CONFIG);
        let read = || std::fs::read_to_string(&config).unwrap();

        prepare_root(&root, true).unwrap();
        assert!(!config.exists() && !touched(), "dry run wrote");

        prepare_root(&root, false).unwrap();
        assert_eq!(read(), example);
        assert!(touched(), "build.rs not touched");

        set_old();
        // The installed root config still on `[harness]`: the repair renames it (Anvil).
        std::fs::write(&config, "TOP = \"mine\"\n\n[harness]\nmodel = \"m\"\n").unwrap();
        prepare_root(&root, false).unwrap();
        let repaired = read();
        assert!(
            repaired.starts_with("TOP = \"mine\"\n\n[anvil]\nmodel = \"m\"\n"),
            "{repaired}"
        );
        assert!(
            repaired.contains("[saengharness]") && repaired.contains("ctx = true"),
            "{repaired}"
        );
        assert!(touched(), "kept config not embedded");

        // The last release build embedded these bytes: no touch, no ~10 min rebuild.
        let out = test_bot::target_dir(&root).join("release/build/common-1a2b/out");
        if out.starts_with(&root) {
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(out.join(CONFIG), &repaired).unwrap();
            let some = "const EMBEDDED_CONFIG: Option<&str> = Some(include_str!(\"x\"));\n";
            std::fs::write(out.join("embedded_config.rs"), some).unwrap();
            set_old();
            prepare_root(&root, false).unwrap();
            assert!(!touched(), "unchanged config touched build.rs");

            // A stale copy beside a newer `None` build does not count.
            let none = "const EMBEDDED_CONFIG: Option<&str> = None;\n";
            std::fs::write(out.join("embedded_config.rs"), none).unwrap();
            prepare_root(&root, false).unwrap();
            assert!(touched(), "config the last build lacked not embedded");

            set_old();
            std::fs::write(out.join("embedded_config.rs"), some).unwrap();
            std::fs::write(&config, format!("{repaired}NEW = 1\n")).unwrap();
            prepare_root(&root, false).unwrap();
            assert!(touched(), "changed config not embedded");

            // New cargo layout `build/common/<hash>/out` counts the same.
            std::fs::remove_dir_all(&out).unwrap();
            let new_out = test_bot::target_dir(&root).join("release/build/common/ab12/out");
            std::fs::create_dir_all(&new_out).unwrap();
            std::fs::write(new_out.join(CONFIG), std::fs::read(&config).unwrap()).unwrap();
            std::fs::write(new_out.join("embedded_config.rs"), some).unwrap();
            set_old();
            prepare_root(&root, false).unwrap();
            assert!(!touched(), "new-layout unchanged config touched build.rs");
        }

        std::fs::write(&config, "TOP = \n").unwrap();
        let err = prepare_root(&root, false).unwrap_err();
        assert!(err.starts_with("root config: "), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parse_reads_every_option_and_refuses_bad_ones() {
        let opts = parse(&args(&[
            "--dir",
            r"D:\Apps\S",
            "--config",
            "c.toml",
            "--replace-config",
            "--channel",
            " 123 ",
            "--owner",
            "456",
            "--backend",
            "Claude",
            "--no-autostart",
            "--no-start",
            "--dry-run",
            "--prepare-root",
            "--now",
        ]))
        .unwrap();
        assert_eq!(
            opts,
            Options {
                dir: Some(r"D:\Apps\S".into()),
                config: Some("c.toml".into()),
                new: false,
                replace: true,
                channel: Some("123".into()),
                owner: Some("456".into()),
                backend: Some("claude".into()),
                autostart: false,
                start: false,
                dry_run: true,
                prepare_root: true,
                now: true,
            }
        );
        let plain = parse(&[]).unwrap();
        assert!(plain.start && plain.autostart && !plain.new && !plain.prepare_root);
        assert!(!plain.now, "default: stage beside a running bot");
        let err = |words: &[&str]| parse(&args(words)).unwrap_err();
        assert!(err(&["--dir"]).contains("--dir needs a value"));
        assert!(err(&["--force"]).contains("unknown option"));
        assert!(err(&["--channel", "12a"]).contains("--channel needs digits only"));
        assert!(err(&["--owner", ""]).contains("--owner needs digits only"));
        assert!(err(&["--backend", "rm -rf"]).contains("--backend needs a backend key"));
        assert!(err(&["--new", "--config", "c"]).contains("exclude each other"));
    }

    #[test]
    fn set_key_replaces_inserts_or_appends_and_keeps_crlf() {
        let text = "[saengharness]\r\nautostart = \"\"\r\nbackend = \"claude\"\r\n[rea]\r\nautostart = \"x\"\r\n";
        assert_eq!(
            set_key(text, "saengharness", "autostart", "true"),
            "[saengharness]\r\nautostart = \"true\"\r\nbackend = \"claude\"\r\n[rea]\r\nautostart = \"x\"\r\n"
        );
        assert_eq!(
            set_key(
                "[saengharness]\nbackend = \"claude\"\n[x]\n",
                "saengharness",
                "autostart",
                "true"
            ),
            "[saengharness]\nautostart = \"true\"\nbackend = \"claude\"\n[x]\n"
        );
        assert_eq!(
            set_key(
                "[discord]\ntoken = \"t\"\n",
                "saengharness",
                "autostart",
                "true"
            ),
            "[discord]\ntoken = \"t\"\n\n[saengharness]\nautostart = \"true\"\n"
        );
        // A key in another section is not the one under [saengharness].
        assert_eq!(
            set_key(
                "[azdo]\nautostart = \"\"\n[saengharness]\n",
                "saengharness",
                "autostart",
                "true"
            ),
            "[azdo]\nautostart = \"\"\n[saengharness]\nautostart = \"true\"\n"
        );
    }

    #[test]
    fn set_key_top_level_and_quotes_the_value() {
        let text =
            "A = \"1\"\nDISCORD_CHANNEL_ID = \"\"\n\n[saengharness]\nDISCORD_CHANNEL_ID = \"x\"\n";
        assert_eq!(
            set_key(text, "", "DISCORD_CHANNEL_ID", "42"),
            "A = \"1\"\nDISCORD_CHANNEL_ID = \"42\"\n\n[saengharness]\nDISCORD_CHANNEL_ID = \"x\"\n"
        );
        assert_eq!(
            set_key("[saengharness]\n", "", "DISCORD_OWNER_ID", "7"),
            "DISCORD_OWNER_ID = \"7\"\n[saengharness]\n"
        );
        assert_eq!(
            set_key("", "", "DISCORD_BOT_TOKEN", r#"a"b\c"#),
            "DISCORD_BOT_TOKEN = \"a\\\"b\\\\c\"\n"
        );
    }

    #[test]
    fn apply_sets_every_edit_on_the_config() {
        let opts = parse(&args(&["--channel", "42", "--backend", "harness"])).unwrap();
        let config = apply(
            "DISCORD_CHANNEL_ID = \"\"\n[saengharness]\nautostart = \"\"\n",
            &edits(&opts, Some("tok".into())),
        );
        assert_eq!(
            config,
            "DISCORD_BOT_TOKEN = \"tok\"\nDISCORD_CHANNEL_ID = \"42\"\n[saengharness]\nbackend = \"harness\"\nautostart = \"true\"\n"
        );
        // A blank token is not written; --no-autostart clears the key.
        let off = parse(&args(&["--no-autostart"])).unwrap();
        assert_eq!(
            edits(&off, Some("  ".into())),
            [("saengharness", "autostart", String::new())]
        );
        assert_eq!(
            shown("", "DISCORD_BOT_TOKEN", "tok"),
            "DISCORD_BOT_TOKEN = (hidden)"
        );
    }

    /// A temp root with a config.example.toml, a seed config and an install dir.
    fn install_root(
        name: &str,
        example: bool,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root =
            std::env::temp_dir().join(format!("xtask-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        if example {
            std::fs::write(
                root.join(EXAMPLE),
                "TOP = \"a\"\n\n[saengharness]\nctx = true\n",
            )
            .unwrap();
        }
        let seed = root.join("seed.toml");
        std::fs::write(&seed, "TOP = \"seed\"\n").unwrap();
        let dir = root.join("dist");
        (root, seed, dir)
    }

    #[test]
    fn run_dry_run_prints_the_plan_and_touches_nothing() {
        let (root, seed, dir) = install_root("dry", true);
        let arg = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let dry = |mut args: Vec<String>| {
            args.insert(0, arg(&dir));
            args.insert(0, "--dir".to_string());
            args.push("--dry-run".to_string());
            run(&root, &args)
        };
        // Unknown option errors before anything runs.
        assert!(run(&root, &["--bogus".to_string()]).is_err());
        // --config seed file: plan only, nothing copied or written.
        assert_eq!(dry(vec!["--config".to_string(), arg(&seed)]).unwrap(), 0);
        assert!(!dir.join(EXE).exists(), "dry run copied the exe");
        assert!(!dir.join(CONFIG).exists(), "dry run seeded the config");
        // --new: the example is the source; a missing root config stays pending.
        assert_eq!(dry(vec!["--new".to_string()]).unwrap(), 0);
        assert_eq!(dry(vec![]).unwrap(), 0);
        assert!(
            !root.join(CONFIG).exists(),
            "dry run created the root config"
        );
        // A missing source stops with the fix in the message; --new without an example too.
        let err = dry(vec!["--config".to_string(), arg(&root.join("nope.toml"))]).unwrap_err();
        assert!(err.contains("missing: pass --config"), "{err}");
        let (empty, _, empty_dir) = install_root("bare", false);
        let bare = vec![
            "--dir".to_string(),
            arg(&empty_dir),
            "--new".to_string(),
            "--dry-run".to_string(),
        ];
        assert!(run(&empty, &bare).is_err());
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn run_prepare_root_prepares_and_stops_there() {
        let (root, _, _) = install_root("prep", true);
        std::fs::create_dir_all(root.join("crates").join("common")).unwrap();
        std::fs::write(root.join("crates").join("common").join("build.rs"), "").unwrap();
        assert_eq!(run(&root, &["--prepare-root".to_string()]).unwrap(), 0);
        assert!(root.join(CONFIG).is_file(), "root config created");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn build_release_reports_a_failed_build() {
        let tmp = std::env::temp_dir().join(format!("xtask-install-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let err = build_release(&tmp).unwrap_err();
        assert!(err.contains("build failed"), "{err}");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// The cache the craft build drops its exe into is the one `crates/bot/build.rs` reads.
    #[test]
    fn the_vendored_cache_sits_under_localappdata() {
        let cache = vendored_cache().unwrap();
        assert!(
            cache.ends_with(r"Saengharness\vendored-cache"),
            "{}",
            cache.display()
        );
    }

    #[test]
    fn embeds_icon_checks_the_built_bytes() {
        let root = std::env::temp_dir().join(format!("xtask-install-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let icon = b"ICON-BYTES-123";
        std::fs::write(root.join(ICON), icon).unwrap();
        let built = root.join("built.exe");
        std::fs::write(&built, b"exe ICON-BYTES-123 exe").unwrap();
        assert!(embeds_icon(&root, &built).unwrap());
        std::fs::write(&built, b"exe without it").unwrap();
        assert!(!embeds_icon(&root, &built).unwrap());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn backup_copies_once_and_skips_a_missing_file() {
        let dir = std::env::temp_dir().join(format!("xtask-install-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(CONFIG);
        std::fs::write(&file, "TOP = \"a\"\n").unwrap();
        backup(&file).unwrap();
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            2,
            "one .bak created"
        );
        backup(&dir.join("missing.toml")).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn stop_reports_nothing_to_stop_for_a_missing_exe() {
        stop(Path::new("Z:/no/such/dir/saengharness.exe")).unwrap();
    }

    fn replace_exe_dir(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("xtask-replace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (built, exe) = (dir.join("built.exe"), dir.join("old.exe"));
        std::fs::write(&built, "new").unwrap();
        std::fs::write(&exe, "old").unwrap();
        (dir, built, exe)
    }

    /// Opens `path` with no sharing: every other open fails `os error 32`, like the exe in the
    /// moment after its process died.
    #[cfg(windows)]
    fn hold(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn replace_exe_waits_out_a_file_still_in_use() {
        let (dir, built, exe) = replace_exe_dir("waits");
        let held = hold(&exe);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(held);
        });
        let copied = replace_exe(&built, &exe, 60, std::time::Duration::from_millis(100));
        release.join().unwrap();
        assert_eq!(copied, Ok(3));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn replace_exe_gives_up_with_the_reason_when_the_file_stays_in_use() {
        let (dir, built, exe) = replace_exe_dir("gives-up");
        let held = hold(&exe);
        let err = replace_exe(&built, &exe, 2, std::time::Duration::from_millis(10)).unwrap_err();
        drop(held);
        assert!(err.contains("after 2 tries"), "{err}");
        assert!(err.contains("os error 32"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Owner 2026-11-09 (drain-then-swap): a running bot gets the build as `<exe>.new`; every
    /// later install replaces it, so the swap takes the newest; a plain install clears it.
    #[test]
    fn stage_writes_the_new_exe_beside_and_a_rerun_replaces_it() {
        let (dir, built, exe) = replace_exe_dir("stage");
        let new = staged(&exe);
        assert_eq!(new, dir.join("old.exe.new"));
        assert_eq!(stage(&built, &exe), Ok(3));
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(&exe).unwrap(),
            "old",
            "running exe untouched"
        );
        std::fs::write(&built, "newer").unwrap();
        assert_eq!(stage(&built, &exe), Ok(5));
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "newer");
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        clear_stage(&exe);
        assert!(!new.exists());
        clear_stage(&exe); // nothing staged: no error
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stage_fails_with_the_path_when_the_build_is_missing() {
        let (dir, _, exe) = replace_exe_dir("stage-missing");
        let err = stage(&dir.join("missing.exe"), &exe).unwrap_err();
        assert!(err.starts_with("stage "), "{err}");
        assert!(!staged(&exe).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn running_is_false_for_an_exe_nobody_runs() {
        assert_eq!(
            running(Path::new("Z:/no/such/dir/saengharness.exe")),
            Ok(false)
        );
        let (dir, _, exe) = replace_exe_dir("running");
        assert_eq!(running(&exe), Ok(false), "a file nobody runs");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn replace_exe_fails_at_once_on_any_other_copy_error() {
        let (dir, _, exe) = replace_exe_dir("other-error");
        let started = std::time::Instant::now();
        let err = replace_exe(
            &dir.join("missing.exe"),
            &exe,
            5,
            std::time::Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(err.starts_with("copy "), "{err}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{err}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn detach_runs_a_command_with_a_scrubbed_env_block() {
        let env = vec![(
            std::ffi::OsString::from("XTASK_DETACH_ENV"),
            std::ffi::OsString::from("1"),
        )];
        let pid = detach("cmd /c exit 0", None, Some(&env)).unwrap();
        assert!(pid > 0);
    }
}
