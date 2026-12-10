//! `cargo xtask install` on Linux (the Linux installer).
//! cargo xtask install [--dir <path>] [--config <file> | --new] [--replace-config] [--channel <id>]
//!   [--owner <id>] [--backend <key>] [--no-autostart] [--no-start] [--dry-run] [--non-interactive|-y]
//!   [--jobs <n>] [--target-dir <path>] [--clean] [--allow-root] [--help]
//! Steps: 1 prerequisites, 2 repo-root `config.toml` (`install::prepare_root`), 3 release build
//! (retried once at `--jobs 2` after a rustc OOM), 4 atomic binary install, 5 `<dir>/config.toml`
//! (seed, backup, edits, mode 0600), 6 `saengharness.service` (systemd --user; root: system unit).
//! Pure logic (flags, XDG paths, unit text, retry decision, log pruning) is below and tested on
//! every OS; the side effects (`effects`) compile on every OS too (only the few `cfg(unix)` lines
//! differ) and `install::run` calls them on Linux only.
//! Exit: 0 installed / dry run / cancelled / `--help`; 1 failure; 2 usage error (`Err`).
//! The token comes from env `SAENGHARNESS_INSTALL_TOKEN` or a hidden prompt; it is never put on a
//! command line, printed or logged (`install::shown` prints `(hidden)`).

use crate::install::{self, Options};
use std::path::{Path, PathBuf};

const BIN: &str = "saengharness";
const UNIT: &str = "saengharness.service";
const DEFAULT_JOBS: u32 = 4;
const RETRY_JOBS: u32 = 2;
const KEEP_LOGS: usize = 20;
const USAGE: &str = "usage: cargo xtask install [--dir <path>] [--config <file> | --new] \
    [--replace-config] [--channel <id>] [--owner <id>] [--backend <key>] [--no-autostart] \
    [--no-start] [--dry-run] [--non-interactive|-y] [--jobs <n>] [--target-dir <path>] [--clean] \
    [--allow-root]";
/// Flags that take a value and are handled by `install::parse`.
const BASE_VALUE_FLAGS: [&str; 5] = ["--dir", "--config", "--channel", "--owner", "--backend"];
const BASE_BOOL_FLAGS: [&str; 5] = [
    "--new",
    "--replace-config",
    "--no-autostart",
    "--no-start",
    "--dry-run",
];

#[derive(Debug, PartialEq)]
struct LinuxOptions {
    base: Options,
    jobs: u32,
    target_dir: Option<PathBuf>,
    clean: bool,
    allow_root: bool,
    non_interactive: bool,
}

#[derive(Debug, PartialEq)]
enum Parsed {
    Help,
    Run(LinuxOptions),
}

/// The Linux flags are taken here; the shared ones go through `install::parse` (one rule set).
/// Windows-only flags (`--prepare-root`, `--now`) are unknown here.
fn parse_linux(args: &[String]) -> Result<Parsed, String> {
    parse_inner(args).map_err(|e| match e.contains("usage:") {
        true => e,
        false => format!("{e}; {USAGE}"),
    })
}

fn parse_inner(args: &[String]) -> Result<Parsed, String> {
    let usage = |msg: String| format!("{msg}; {USAGE}");
    let (mut jobs, mut target_dir) = (DEFAULT_JOBS, None);
    let (mut clean, mut allow_root, mut non_interactive) = (false, false, false);
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--jobs" => {
                let v = crate::util::value(&mut it, arg)?;
                jobs = match v.parse::<u32>() {
                    Ok(n) if n >= 1 => n,
                    _ => return Err(usage(format!("--jobs needs a positive number, got {v:?}"))),
                };
            }
            "--target-dir" => target_dir = Some(crate::util::value(&mut it, arg)?.into()),
            "--clean" => clean = true,
            "--allow-root" => allow_root = true,
            "--non-interactive" | "-y" => non_interactive = true,
            a if BASE_VALUE_FLAGS.contains(&a) => {
                rest.push(arg.clone());
                rest.push(crate::util::value(&mut it, arg)?.to_owned());
            }
            a if BASE_BOOL_FLAGS.contains(&a) => rest.push(arg.clone()),
            _ => return Err(usage(format!("unknown option {arg:?}"))),
        }
    }
    let base = install::parse(&rest).map_err(|e| {
        let cause = e.split("; usage:").next().unwrap_or(&e);
        usage(cause.to_owned())
    })?;
    Ok(Parsed::Run(LinuxOptions {
        base,
        jobs,
        target_dir,
        clean,
        allow_root,
        non_interactive,
    }))
}

/// The environment the paths derive from; empty values count as unset (bash `${V:-default}`).
#[derive(Debug, PartialEq)]
struct Env {
    home: PathBuf,
    data: Option<PathBuf>,
    state: Option<PathBuf>,
    cache: Option<PathBuf>,
    config: Option<PathBuf>,
    cargo_target: Option<PathBuf>,
}

impl Env {
    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Env, String> {
        let var = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Ok(Env {
            home: var("HOME").ok_or("HOME unset or empty")?,
            data: var("XDG_DATA_HOME"),
            state: var("XDG_STATE_HOME"),
            cache: var("XDG_CACHE_HOME"),
            config: var("XDG_CONFIG_HOME"),
            cargo_target: var("CARGO_TARGET_DIR"),
        })
    }

    fn pick(&self, xdg: &Option<PathBuf>, fallback: &str) -> PathBuf {
        xdg.clone().unwrap_or_else(|| self.home.join(fallback))
    }

    fn default_dir(&self) -> PathBuf {
        self.pick(&self.data, ".local/share").join(BIN)
    }

    fn log_dir(&self) -> PathBuf {
        self.pick(&self.state, ".local/state")
            .join(BIN)
            .join("logs")
    }

    fn default_target(&self) -> PathBuf {
        self.pick(&self.cache, ".cache").join(BIN).join("target")
    }

    /// `--target-dir`, else env `CARGO_TARGET_DIR`, else the cache default (never the repo).
    fn target_dir(&self, given: Option<&Path>) -> PathBuf {
        given
            .map(Path::to_path_buf)
            .or_else(|| self.cargo_target.clone())
            .unwrap_or_else(|| self.default_target())
    }

    fn unit_dir(&self, system: bool) -> PathBuf {
        match system {
            true => PathBuf::from("/etc/systemd/system"),
            false => self.pick(&self.config, ".config").join("systemd/user"),
        }
    }
}

/// `p` made absolute against `cwd` (no symlink or `..` resolution: ponytail, `realpath -m` upgrade).
fn absolute(p: &Path, cwd: &Path) -> PathBuf {
    match p.is_absolute() {
        true => p.to_path_buf(),
        false => cwd.join(p),
    }
}

/// The systemd unit. `%` is doubled (a specifier); a quote or newline in the path is refused.
fn unit_text(dir: &str, system: bool) -> Result<String, String> {
    if dir.contains(['"', '\n', '\r']) {
        return Err(format!(
            "install dir {dir:?} holds a quote or newline: not allowed in a unit"
        ));
    }
    let dir = dir.replace('%', "%%");
    let wanted = if system {
        "multi-user.target"
    } else {
        "default.target"
    };
    Ok(format!(
        "[Unit]\nDescription=Saengharness\nAfter=network-online.target\n\
         Wants=network-online.target\n\n[Service]\nType=simple\nWorkingDirectory={dir}\n\
         ExecStart=\"{dir}/{BIN}\" --config \"{dir}/config.toml\"\nRestart=on-failure\n\
         RestartSec=5\n\n[Install]\nWantedBy={wanted}\n"
    ))
}

/// The `systemctl` argument lists of step 6, in order.
fn service_commands(system: bool, start: bool) -> Vec<Vec<String>> {
    let scope: &[&str] = if system { &[] } else { &["--user"] };
    let cmd = |verb: &[&str]| {
        scope
            .iter()
            .chain(verb)
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    };
    let mut out = vec![cmd(&["daemon-reload"]), cmd(&["enable", UNIT])];
    if start {
        out.push(cmd(&["restart", UNIT]));
    }
    out
}

/// A failed build is retried once at [`RETRY_JOBS`] only after a rustc OOM and only when that
/// lowers the job count.
fn retry_jobs(ok: bool, out: &str, jobs: u32) -> Option<u32> {
    (!ok && install::out_of_memory(out).is_some() && jobs > RETRY_JOBS).then_some(RETRY_JOBS)
}

/// `cargo build` arguments; the token is never among them (it lives in the env only).
fn build_args(jobs: u32) -> Vec<String> {
    ["build", "--release", "-p", BIN, "--jobs"]
        .into_iter()
        .map(String::from)
        .chain([jobs.to_string()])
        .collect()
}

/// `install-*.log` names to delete: all but the newest `keep` (names sort by their timestamp).
fn stale_logs(names: &[String], keep: usize) -> Vec<String> {
    let mut logs: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("install-") && n.ends_with(".log"))
        .collect();
    logs.sort_unstable_by(|a, b| b.cmp(a));
    logs.into_iter().skip(keep).cloned().collect()
}

/// Root is refused unless `--allow-root`.
fn root_refusal(euid: u32, allow_root: bool) -> Option<&'static str> {
    (euid == 0 && !allow_root).then_some(
        "do not run as root (the build and the service belong to your normal user); \
         to install for root anyway, add --allow-root",
    )
}

const TOOLS: [&str; 4] = ["cargo", "git", "cc", "curl"];

fn missing_tools(have: impl Fn(&str) -> bool) -> Vec<&'static str> {
    TOOLS.into_iter().filter(|t| !have(t)).collect()
}

fn prereq_hint(has_pacman: bool) -> &'static str {
    match has_pacman {
        true => {
            "Arch/CachyOS: sudo pacman -S --needed rustup git base-devel curl && rustup default stable"
        }
        false => "install git, a C compiler (gcc/clang), curl, and Rust from https://rustup.rs",
    }
}

/// The config the install seeds from: `--config`, `--new`, else the repo `config.toml`.
fn pick_source(opts: &Options, root: &Path) -> PathBuf {
    match (&opts.config, opts.new) {
        (Some(file), _) => file.clone(),
        (None, true) => root.join(install::EXAMPLE),
        (None, false) => root.join(install::CONFIG),
    }
}

/// `install::edits` without the Windows-only `[saengharness] autostart` key (the unit does that).
fn linux_edits(opts: &Options, token: Option<String>) -> Vec<(&'static str, &'static str, String)> {
    install::edits(opts, token)
        .into_iter()
        .filter(|(_, key, _)| *key != "autostart")
        .collect()
}

/// Top-level `KEY = "value"` (before the first `[section]`): the value, `None` when absent/empty.
fn top_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .take_while(|l| !l.trim_start().starts_with('['))
        .filter_map(|l| l.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .map(|(_, v)| v.trim().trim_matches('"').to_owned())
        .filter(|v| !v.is_empty())
}

/// `<time> <LEVEL> <text>` (the Windows install log's line shape).
fn log_line(time: &str, level: &str, text: &str) -> String {
    format!("{time} {level} {text}")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let opts = match parse_linux(args)? {
        Parsed::Help => {
            println!("{USAGE}");
            return Ok(0);
        }
        Parsed::Run(opts) => opts,
    };
    let env = Env::from_lookup(|k| std::env::var(k).ok())?;
    let mut log = effects::Log::open(&env.log_dir());
    match effects::execute(root, &opts, &env, &mut log) {
        Ok(code) => Ok(code),
        Err(e) => {
            log.line("ERROR", &format!("install: error: {e}"), true);
            Ok(1)
        }
    }
}

mod effects {
    use super::*;
    use crate::{install, util};
    use std::io::{BufRead, IsTerminal, Write};

    use std::process::{Command, Stdio};

    /// Console + `install-<time>.log`; a log that cannot be opened is reported, then skipped.
    pub struct Log(Option<std::fs::File>);

    impl Log {
        pub fn open(dir: &Path) -> Log {
            let name = format!(
                "install-{}.log",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            );
            let file = std::fs::create_dir_all(dir)
                .and_then(|()| {
                    private_options()
                        .create(true)
                        .append(true)
                        .open(dir.join(&name))
                })
                .map_err(|e| eprintln!("install: warn: no install log in {}: {e}", dir.display()))
                .ok(); // silent-ok: reported on the line above; the install still runs
            if file.is_some() {
                println!("install: log: {}", dir.join(&name).display());
            }
            Log(file)
        }

        /// `console` = also print (stderr for WARN/ERROR).
        pub fn line(&mut self, level: &str, text: &str, console: bool) {
            if console {
                match level {
                    "INFO" => println!("{text}"),
                    _ => eprintln!("{text}"),
                }
            }
            if let Some(file) = &mut self.0 {
                let now = chrono::Local::now()
                    .format("%Y-%m-%d %H:%M:%S%.3f")
                    .to_string();
                writeln!(file, "{}", log_line(&now, level, text))
                    .unwrap_or_else(|e| eprintln!("install: warn: log write failed: {e}"));
            }
        }

        fn info(&mut self, text: &str) {
            self.line("INFO", &format!("install: {text}"), true);
        }

        fn warn(&mut self, text: &str) {
            self.line("WARN", &format!("install: warn: {text}"), true);
        }
    }

    fn on_path(tool: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
    }

    fn io(what: &str, path: &Path) -> impl FnOnce(std::io::Error) -> String {
        let (what, path) = (what.to_owned(), path.display().to_string());
        move |e| format!("{what} {path}: {e}")
    }

    /// Reads a line from the terminal (`/dev/tty`); `hidden` turns echo off around the read.
    fn prompt(text: &str, hidden: bool) -> String {
        let Ok(tty) = std::fs::File::open("/dev/tty") else {
            return String::new();
        };
        let stty = |arg: &str| {
            let stdin = tty.try_clone().map_or(Stdio::null(), Stdio::from);
            Command::new("stty")
                .arg(arg)
                .stdin(stdin)
                .status()
                .map(drop)
                .unwrap_or_else(|e| eprintln!("install: warn: stty {arg}: {e}"));
        };
        print!("{text}");
        std::io::stdout()
            .flush()
            .unwrap_or_else(|e| eprintln!("install: warn: flush: {e}"));
        if hidden {
            stty("-echo");
        }
        let mut line = String::new();
        std::io::BufReader::new(&tty)
            .read_line(&mut line)
            .unwrap_or_else(|e| {
                eprintln!("install: warn: read tty: {e}");
                0
            });
        if hidden {
            stty("echo");
            println!();
        }
        line.trim().to_owned()
    }

    /// Writes `text` to `path` as mode 0600 through a temp file + rename.
    fn write_private(path: &Path, text: &str) -> Result<(), String> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        private_options()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(io("write", &tmp))?;
        std::fs::rename(&tmp, path).map_err(io("rename to", path))
    }

    /// Effective uid; non-unix hosts report a non-root uid (the installer only runs on Linux).
    #[cfg(unix)]
    fn euid() -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    fn euid() -> u32 {
        u32::MAX
    }

    /// Append/create options whose new files get mode 0600 (unix only; elsewhere the default).
    fn private_options() -> std::fs::OpenOptions {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut o = std::fs::OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o
    }

    /// chmod 0755 (unix only; elsewhere a no-op).
    #[cfg(unix)]
    fn make_executable(path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
    }
    #[cfg(not(unix))]
    fn make_executable(_path: &Path) -> std::io::Result<()> {
        Ok(())
    }

    pub fn execute(root: &Path, o: &LinuxOptions, env: &Env, log: &mut Log) -> Result<i32, String> {
        let euid = euid();
        let system = euid == 0;
        let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
        let dir = absolute(
            &o.base.dir.clone().unwrap_or_else(|| env.default_dir()),
            &cwd,
        );
        let target = absolute(&env.target_dir(o.target_dir.as_deref()), &cwd);
        let built = target.join("release").join(BIN);
        let dry = o.base.dry_run;
        let ask = !o.non_interactive && !dry && std::io::stdin().is_terminal();
        log.info(&format!(
            "Saengharness installer (Linux): from {} into {}",
            root.display(),
            dir.display()
        ));
        if dry {
            log.info("dry run: nothing is built, written or started");
        }

        log.info("step 1/6: prerequisites");
        if let Some(why) = root_refusal(euid, o.allow_root) {
            return Err(why.into());
        }
        let missing = missing_tools(on_path);
        if missing.is_empty() {
            log.info("prerequisites ok: cargo git cc curl");
        } else {
            log.warn(&format!("missing: {}", missing.join(" ")));
            log.warn(prereq_hint(on_path("pacman")));
            match dry {
                true => log.warn("(dry run: continuing)"),
                false => return Err("install the missing tools, then rerun".into()),
            }
        }
        let autostart = match (o.base.autostart, on_path("systemctl")) {
            (true, false) => {
                log.warn("systemctl not found: no autostart service will be created");
                false
            }
            (a, _) => a,
        };

        log.info("step 2/6: repo config.toml (embedded by the build)");
        install::prepare_root(root, dry)?;

        if ask
            && prompt("Build and install now? [Y/n] ", false)
                .to_lowercase()
                .starts_with('n')
        {
            log.warn("cancelled");
            return Ok(0);
        }

        log.info(&format!(
            "step 3/6: building release into {} (cold build takes minutes)",
            target.display()
        ));
        match dry {
            true => log.info(&format!(
                "would run: cargo {}",
                build_args(o.jobs).join(" ")
            )),
            false => build(root, &target, o.jobs, log)?,
        }
        if !dry && !built.is_file() {
            return Err(format!("build finished but {} is missing", built.display()));
        }

        log.info(&format!(
            "step 4/6: installing the binary to {}",
            dir.display()
        ));
        let exe = dir.join(BIN);
        match dry {
            true => log.info(&format!(
                "would copy: {} -> {}",
                built.display(),
                exe.display()
            )),
            false => {
                std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
                let mut staged = exe.as_os_str().to_owned();
                staged.push(".new");
                let staged = PathBuf::from(staged);
                std::fs::copy(&built, &staged).map_err(io("copy to", &staged))?;
                make_executable(&staged).map_err(io("chmod", &staged))?;
                // rename: works while the old binary runs
                std::fs::rename(&staged, &exe).map_err(io("rename to", &exe))?;
                log.info(&format!("installed {}", exe.display()));
            }
        }

        configure(root, o, &dir, ask, dry, log)?;

        log.info(&format!(
            "step 6/6: autostart ({})",
            if system {
                "systemd system service"
            } else {
                "systemd --user"
            }
        ));
        service(&dir, o, env, system, autostart, log)?;

        if o.clean {
            clean_cache(&target, &env.default_target(), dry, log);
        }
        if !dry {
            prune_logs(&env.log_dir(), log);
        }
        log.info("done");
        for note in NOTES {
            log.line("INFO", note, true);
        }
        Ok(0)
    }

    fn build(root: &Path, target: &Path, jobs: u32, log: &mut Log) -> Result<(), String> {
        let target_s = target.to_string_lossy();
        // A fresh vendor stamp: build.rs reruns and re-resolves the latest vendored releases.
        let (stamp_key, stamp) = install::build_env(install::now_secs());
        let mut jobs = jobs;
        loop {
            let (ok, out) = util::cargo_merged_env(
                &build_args(jobs),
                root,
                &[
                    ("CARGO_TARGET_DIR", target_s.as_ref()),
                    (stamp_key, &stamp),
                    install::INCREMENTAL_ENV,
                ],
            )?;
            for l in out.lines() {
                log.line("DEBUG", &format!("install: cargo: {l}"), false);
            }
            if ok {
                return Ok(());
            }
            match retry_jobs(ok, &out, jobs) {
                Some(next) => {
                    log.warn(&format!(
                        "rustc ran out of memory at --jobs {jobs}; retrying once at --jobs {next}"
                    ));
                    jobs = next;
                }
                None => return Err(format!("build failed: {}", install::failure_reason(&out))),
            }
        }
    }

    fn configure(
        root: &Path,
        o: &LinuxOptions,
        dir: &Path,
        ask: bool,
        dry: bool,
        log: &mut Log,
    ) -> Result<(), String> {
        log.info("step 5/6: config");
        let config = dir.join(install::CONFIG);
        let source = pick_source(&o.base, root);
        let seed = o.base.replace || !config.is_file();
        // A dry run leaves a missing root config to be created by the real run.
        let pending = dry && source == root.join(install::CONFIG);
        if seed && !source.is_file() && !pending {
            return Err(format!(
                "config not found: {} (pass --config <file> or --new)",
                source.display()
            ));
        }
        let mut token = std::env::var(install::TOKEN_ENV)
            .ok()
            .filter(|t| !t.trim().is_empty());
        let mut opts = o.base.clone();
        let current = match (seed, source.is_file(), config.is_file()) {
            (true, true, _) => top_value(&util::read(&source)?, "DISCORD_CHANNEL_ID"),
            (false, _, true) => top_value(&util::read(&config)?, "DISCORD_CHANNEL_ID"),
            _ => None,
        };
        if ask {
            if token.is_none() {
                let typed = prompt(
                    "Discord bot token (hidden; Enter = keep what the config has): ",
                    true,
                );
                token = Some(typed).filter(|t| !t.is_empty());
            }
            if opts.channel.is_none() {
                let shown = current.as_deref().unwrap_or("none");
                let typed = prompt(&format!("Discord channel id [Enter = {shown}]: "), false);
                if !typed.is_empty() {
                    opts.channel = Some(install::digits("channel id", &typed)?);
                }
            }
        }
        let edits = linux_edits(&opts, token);
        if dry {
            let verb = if seed {
                format!("seed {} from {}", config.display(), source.display())
            } else {
                format!("keep {}", config.display())
            };
            log.info(&format!("would {verb}"));
            for (s, k, v) in &edits {
                log.info(&format!("would set: {}", install::shown(s, k, v)));
            }
            return Ok(());
        }
        std::fs::create_dir_all(dir).map_err(io("create", dir))?;
        let text = match seed {
            true => {
                install::backup(&config)?;
                let old = config.is_file().then(|| util::read(&config)).transpose()?;
                install::seed_text(old.as_deref(), &util::read(&source)?)?
            }
            false => util::read(&config)?,
        };
        let text = install::apply(&text, &edits);
        write_private(&config, &text)?;
        log.info(&format!(
            "{} {} (mode 0600)",
            if seed { "seeded" } else { "kept" },
            config.display()
        ));
        for (s, k, v) in &edits {
            log.info(&format!("set {}", install::shown(s, k, v)));
        }
        if top_value(&text, "DISCORD_BOT_TOKEN").is_none() {
            log.warn(&format!(
                "no token: set DISCORD_BOT_TOKEN in {} before the bot can connect",
                config.display()
            ));
        }
        if top_value(&text, "DISCORD_CHANNEL_ID").is_none() {
            log.warn(&format!(
                "no channel id: set DISCORD_CHANNEL_ID in {}",
                config.display()
            ));
        }
        Ok(())
    }

    fn systemctl(args: &[String]) -> Result<(), String> {
        let status = Command::new("systemctl")
            .args(args)
            .status()
            .map_err(|e| format!("systemctl {}: {e}", args.join(" ")))?;
        match status.success() {
            true => Ok(()),
            false => Err(format!(
                "systemctl {} failed ({status}); try journalctl -u {UNIT}",
                args.join(" ")
            )),
        }
    }

    fn service(
        dir: &Path,
        o: &LinuxOptions,
        env: &Env,
        system: bool,
        autostart: bool,
        log: &mut Log,
    ) -> Result<(), String> {
        let (exe, config) = (dir.join(BIN), dir.join(install::CONFIG));
        if !autostart {
            log.info(&format!(
                "autostart off: start it by hand: \"{}\" --config \"{}\"",
                exe.display(),
                config.display()
            ));
            return Ok(());
        }
        let unit = env.unit_dir(system).join(UNIT);
        let cmds = service_commands(system, o.base.start);
        if o.base.dry_run {
            log.info(&format!("would write: {}", unit.display()));
            for c in &cmds {
                log.info(&format!("would run: systemctl {}", c.join(" ")));
            }
            return Ok(());
        }
        let text = unit_text(&dir.to_string_lossy(), system)?;
        let unit_dir = unit.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(unit_dir).map_err(io("create", unit_dir))?;
        std::fs::write(&unit, text).map_err(io("write", &unit))?;
        log.info(&format!("unit written: {}", unit.display()));
        for c in &cmds {
            log.line(
                "DEBUG",
                &format!("install: run: systemctl {}", c.join(" ")),
                false,
            );
            systemctl(c)?;
        }
        let scope = if system { "" } else { "--user " };
        match o.base.start {
            true => log.info(&format!("started; check: systemctl {scope}status {UNIT}   logs: journalctl {scope}-u {UNIT} -f")),
            false => log.info(&format!("not started (--no-start): systemctl {scope}start {UNIT}")),
        }
        if !system {
            let user = std::env::var("USER").unwrap_or_else(|_| "<user>".into());
            log.info(&format!("to start at boot without logging in (needs admin once): sudo loginctl enable-linger {user}"));
        }
        Ok(())
    }

    /// Only the cache dir this installer chose itself is ever deleted.
    fn clean_cache(target: &Path, default: &Path, dry: bool, log: &mut Log) {
        if target != default {
            log.warn(&format!(
                "--clean ignored: {} was given by you; delete it yourself",
                target.display()
            ));
        } else if dry {
            log.info(&format!("would remove: {}", target.display()));
        } else {
            match std::fs::remove_dir_all(target) {
                Ok(()) => log.info(&format!("build cache removed: {}", target.display())),
                Err(e) => log.warn(&format!("could not remove {}: {e}", target.display())),
            }
        }
    }

    fn prune_logs(dir: &Path, log: &mut Log) {
        let names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        for name in stale_logs(&names, KEEP_LOGS) {
            if let Err(e) = std::fs::remove_file(dir.join(&name)) {
                log.warn(&format!("could not remove old log {name}: {e}"));
            }
        }
    }

    const NOTES: [&str; 5] = [
        "Linux notes (verified in the source, not by running it here):",
        "  - No tray icon; the Task Scheduler autostart is replaced by the systemd service.",
        "  - Process-tree kill, process snapshot and lock-liveness are compile-only no-ops off Windows (docs/process.md).",
        "  - craft-anything, rust-anything and REA are not built (Windows-only xtask steps).",
        "  - A config.toml from a Windows install may hold Windows paths; do not run one Discord token on two machines.",
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn run_opts(a: &[&str]) -> LinuxOptions {
        match parse_linux(&args(a)).unwrap() {
            Parsed::Run(o) => o,
            Parsed::Help => panic!("help"),
        }
    }

    fn env(pairs: &[(&str, &str)]) -> Env {
        let map: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Env::from_lookup(|k| map.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())).unwrap()
    }

    #[test]
    fn parse_defaults_and_every_linux_flag() {
        let o = run_opts(&[]);
        assert_eq!(
            (o.jobs, o.clean, o.allow_root, o.non_interactive),
            (4, false, false, false)
        );
        assert!(o.base.autostart && o.base.start && !o.base.dry_run);
        let o = run_opts(&[
            "--dir",
            "/d",
            "--new",
            "--replace-config",
            "--channel",
            "12",
            "--owner",
            "34",
            "--backend",
            "anvil",
            "--no-autostart",
            "--no-start",
            "--dry-run",
            "-y",
            "--jobs",
            "8",
            "--target-dir",
            "/t",
            "--clean",
            "--allow-root",
        ]);
        assert_eq!(o.jobs, 8);
        assert_eq!(o.target_dir, Some(PathBuf::from("/t")));
        assert_eq!(o.base.dir, Some(PathBuf::from("/d")));
        assert_eq!(o.base.channel.as_deref(), Some("12"));
        assert_eq!(o.base.owner.as_deref(), Some("34"));
        assert_eq!(o.base.backend.as_deref(), Some("anvil"));
        assert!(o.clean && o.allow_root && o.non_interactive && o.base.new && o.base.replace);
        assert!(!o.base.autostart && !o.base.start && o.base.dry_run);
        assert_eq!(parse_linux(&args(&["--help"])).unwrap(), Parsed::Help);
    }

    #[test]
    fn parse_usage_errors_exit_2_through_dispatch_shape() {
        for bad in [
            &["--bogus"][..],
            &["--jobs", "0"],
            &["--jobs", "x"],
            &["--jobs"],
            &["--channel", "12a"],
            &["--new", "--config", "f"],
            &["--prepare-root"],
            &["--now"],
            &["--token", "secret"],
        ] {
            let e = parse_linux(&args(bad)).unwrap_err();
            assert!(e.contains("usage: cargo xtask install"), "{bad:?}: {e}");
            assert!(!e.contains("secret"), "a value must not echo: {e}");
        }
        // a value that looks like a Linux flag belongs to the base flag before it
        assert_eq!(
            run_opts(&["--dir", "--clean"]).base.dir,
            Some(PathBuf::from("--clean"))
        );
    }

    #[test]
    fn xdg_defaults_and_overrides() {
        let e = env(&[("HOME", "/h")]);
        assert_eq!(
            e.default_dir(),
            PathBuf::from("/h/.local/share/saengharness")
        );
        assert_eq!(
            e.log_dir(),
            PathBuf::from("/h/.local/state/saengharness/logs")
        );
        assert_eq!(
            e.default_target(),
            PathBuf::from("/h/.cache/saengharness/target")
        );
        assert_eq!(e.unit_dir(false), PathBuf::from("/h/.config/systemd/user"));
        assert_eq!(e.unit_dir(true), PathBuf::from("/etc/systemd/system"));
        let e = env(&[
            ("HOME", "/h"),
            ("XDG_DATA_HOME", "/x/d"),
            ("XDG_STATE_HOME", "/x/s"),
            ("XDG_CACHE_HOME", ""),
            ("XDG_CONFIG_HOME", "/x/c"),
            ("CARGO_TARGET_DIR", "/ct"),
        ]);
        assert_eq!(e.default_dir(), PathBuf::from("/x/d/saengharness"));
        assert_eq!(e.log_dir(), PathBuf::from("/x/s/saengharness/logs"));
        assert_eq!(
            e.default_target(),
            PathBuf::from("/h/.cache/saengharness/target"),
            "empty = unset"
        );
        assert_eq!(e.target_dir(None), PathBuf::from("/ct"));
        assert_eq!(
            e.target_dir(Some(Path::new("/given"))),
            PathBuf::from("/given")
        );
        assert_eq!(e.unit_dir(false), PathBuf::from("/x/c/systemd/user"));
        assert!(Env::from_lookup(|_| None).is_err());
        assert_eq!(
            absolute(Path::new("r"), Path::new("/c")),
            PathBuf::from("/c/r")
        );
    }

    #[test]
    fn unit_text_quotes_escapes_and_picks_the_target() {
        let t = unit_text("/home/a b/100%/sc", false).unwrap();
        assert!(t.contains("WorkingDirectory=/home/a b/100%%/sc\n"), "{t}");
        assert!(t.contains("ExecStart=\"/home/a b/100%%/sc/saengharness\" --config \"/home/a b/100%%/sc/config.toml\"\n"));
        assert!(t.contains("WantedBy=default.target"));
        assert!(
            unit_text("/x", true)
                .unwrap()
                .contains("WantedBy=multi-user.target")
        );
        assert!(unit_text("/x\"y", false).is_err());
        assert!(unit_text("/x\ny", false).is_err());
    }

    #[test]
    fn service_commands_follow_start_and_scope() {
        let user = service_commands(false, true);
        assert_eq!(user[0], ["--user", "daemon-reload"]);
        assert_eq!(user[1], ["--user", "enable", UNIT]);
        assert_eq!(user[2], ["--user", "restart", UNIT]);
        assert_eq!(service_commands(false, false).len(), 2);
        assert_eq!(service_commands(true, true)[2], ["restart", UNIT]);
    }

    #[test]
    fn oom_retry_only_once_and_only_when_it_lowers_jobs() {
        let oom = "memory allocation of 2359312 bytes failed";
        assert_eq!(retry_jobs(false, oom, 4), Some(2));
        assert_eq!(retry_jobs(false, "failed to allocate 5", 3), Some(2));
        assert_eq!(
            retry_jobs(false, oom, 2),
            None,
            "already at the retry count"
        );
        assert_eq!(retry_jobs(false, oom, 1), None);
        assert_eq!(retry_jobs(true, oom, 4), None, "success");
        assert_eq!(retry_jobs(false, "error: mismatched types", 4), None);
    }

    #[test]
    fn the_token_is_never_on_a_command_line_or_in_output() {
        assert_eq!(
            build_args(4),
            ["build", "--release", "-p", "saengharness", "--jobs", "4"]
        );
        let o = run_opts(&["--channel", "7"]);
        let edits = linux_edits(&o.base, Some("sekret-token".into()));
        assert!(
            edits
                .iter()
                .any(|(_, k, v)| *k == "DISCORD_BOT_TOKEN" && v == "sekret-token")
        );
        assert!(
            !edits.iter().any(|(_, k, _)| *k == "autostart"),
            "Windows-only key"
        );
        for (s, k, v) in &edits {
            assert!(!install::shown(s, k, v).contains("sekret"));
        }
        assert!(
            parse_linux(&args(&["--token", "sekret-token"]))
                .unwrap_err()
                .find("sekret")
                .is_none()
        );
    }

    #[test]
    fn stale_logs_keeps_the_newest_n_and_ignores_other_files() {
        let names: Vec<String> = (1..=25)
            .map(|i| format!("install-20261201-0000{i:02}.log"))
            .chain(["notes.txt".to_string(), "install-x.txt".to_string()])
            .collect();
        let stale = stale_logs(&names, 20);
        assert_eq!(stale.len(), 5);
        assert!(stale.contains(&"install-20261201-000001.log".to_string()));
        assert!(!stale.contains(&"install-20261201-000025.log".to_string()));
        assert!(stale_logs(&names[..3], 20).is_empty());
    }

    #[test]
    fn root_prereqs_source_and_top_value() {
        assert!(root_refusal(0, false).is_some());
        assert!(root_refusal(0, true).is_none());
        assert!(root_refusal(1000, false).is_none());
        assert_eq!(missing_tools(|t| t != "curl" && t != "cc"), ["cc", "curl"]);
        assert!(prereq_hint(true).contains("pacman") && prereq_hint(false).contains("rustup.rs"));
        let root = Path::new("/r");
        assert_eq!(
            pick_source(&run_opts(&[]).base, root),
            Path::new("/r").join("config.toml")
        );
        assert_eq!(
            pick_source(&run_opts(&["--new"]).base, root),
            Path::new("/r").join("config.example.toml")
        );
        assert_eq!(
            pick_source(&run_opts(&["--config", "/c.toml"]).base, root),
            Path::new("/c.toml")
        );
        let text = "DISCORD_CHANNEL_ID = \"55\"\nEMPTY = \"\"\n[a]\nDISCORD_BOT_TOKEN = \"x\"\n";
        assert_eq!(top_value(text, "DISCORD_CHANNEL_ID").as_deref(), Some("55"));
        assert_eq!(top_value(text, "EMPTY"), None);
        assert_eq!(
            top_value(text, "DISCORD_BOT_TOKEN"),
            None,
            "inside a section"
        );
        assert_eq!(log_line("T", "WARN", "x"), "T WARN x");
    }
}
