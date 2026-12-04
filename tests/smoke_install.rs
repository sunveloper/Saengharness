//! Live smoke: the real installer into a temp folder (path with a space), `-NoStart`/`--no-start`
//! so no bot runs and no `Saengharness` task is created (owner only, docs/tray.md) (S11.119). Proves the release
//! build, the copy, the config seed + edits (top-level channel, `[saengharness] autostart`), a
//! leftover `config.local.toml` ignored (left as it is), a rerun keeping the edited config, the saved answers (reused with no
//! `-Dir`, the saved `-Config` file replacing the installed config, `1` use / `2` start over; a saved `-Config` file that is gone is ignored), and the `install.ps1` wizard driven step by step with
//! scripted answers, under Windows PowerShell 5.1 and PowerShell 7 (when `pwsh` is on PATH).
//! The copied exe embeds the current `assets/Lara2.ico`. An installed exe still locked at copy
//! time is waited out. Not driven: the UAC relaunch, a real
//! console, a real start (the pipe release after it: `install::tests::a_detached_child_*` in
//! xtask, two hops like cargo -> xtask), `install.cmd` itself. A rustc OOM drives the real `xtask`
//! binary with a fake `cargo` that reports the captured `memory allocation of … failed` text on the
//! first bot build, so both the `--jobs 4` build and the `--jobs 2` retry run for real.
//! Windows only (the task refuses elsewhere). Run:
//! `cargo test --test all smoke_install:: -- --ignored --nocapture` (docs/dev-scripts.md#install).

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn report(what: &str, out: std::process::Output) -> (Option<i32>, String) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- {what}: {}\n{text}", out.status);
    (out.status.code(), text)
}

fn xtask(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root().join("xtask").join("Cargo.toml"))
        .arg("--")
        .args(args)
        .output()
        .unwrap();
    report(&format!("xtask {}", args.join(" ")), out)
}

/// Windows PowerShell 5.1, plus PowerShell 7 when `pwsh` is on PATH (install.cmd prefers it).
fn hosts() -> Vec<PathBuf> {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut all =
        vec![PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")];
    let pwsh = Command::new("pwsh")
        .args(["-NoProfile", "-Command", "(Get-Process -Id $PID).Path"])
        .stdin(std::process::Stdio::null())
        .output();
    match pwsh {
        Ok(out) if out.status.success() => {
            all.push(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
        }
        _ => println!("pwsh not found: PowerShell 7 legs skipped"),
    }
    all
}

fn powershell(exe: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(exe)
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    report(&format!("{} {}", exe.display(), args.join(" ")), out)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// An install with a changed root config touches `crates/common/build.rs`, so a parallel test's `cargo run xtask` relinks
/// the `xtask.exe` another test is running: `Access is denied. (os error 5)`. One at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(windows)]
#[test]
#[ignore = "live: real release build + install into a temp dir; run with --ignored"]
fn install_builds_copies_and_seeds_the_config_with_autostart() {
    let _serial = serial();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    let source = tmp.path().join("seed.toml");
    std::fs::write(
        &source,
        "[saengharness]\r\nautostart = \"\"\r\nbackend = \"harness\"\r\n",
    )
    .unwrap();
    let (dir_s, source_s) = (dir.to_str().unwrap(), source.to_str().unwrap());
    let install = [
        "install",
        "--dir",
        dir_s,
        "--config",
        source_s,
        "--no-start",
    ];

    let (code, text) = xtask(&[&install[..], &["--channel", "42"]].concat());
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("install: seeded"), "{text}");
    // The repo-root config is repaired and embedded before every build.
    assert!(text.contains("install: root config: "), "{text}");
    assert!(
        text.contains("install: debug: embed: touched ")
            || text.contains("install: debug: embed: root config unchanged since the last build"),
        "{text}"
    );
    let exe = dir.join("saengharness.exe");
    let built = root().join("target/release/saengharness.exe");
    assert_eq!(
        std::fs::metadata(&exe).unwrap().len(),
        std::fs::metadata(&built).unwrap().len()
    );
    // Cargo rebuilds on mtimes only, so install checks the tray icon bytes made it in.
    assert!(
        text.contains("install: debug: embed: assets/Lara2.ico ("),
        "{text}"
    );
    let icon = std::fs::read(root().join("assets/Lara2.ico")).unwrap();
    let installed = std::fs::read(&exe).unwrap();
    assert!(
        installed.windows(icon.len()).any(|w| w == icon.as_slice()),
        "installed exe lacks the current Lara2.ico"
    );
    let config = dir.join("config.toml");
    assert_eq!(
        read(&config),
        "DISCORD_CHANNEL_ID = \"42\"\r\n[saengharness]\r\nautostart = \"true\"\r\nbackend = \"harness\"\r\n"
    );

    // The owner edits the installed config; a reinstall keeps it.
    std::fs::write(&config, "[saengharness]\nbackend = \"claude\"\n").unwrap();
    let (code, text) = xtask(&install);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("install: kept"), "{text}");
    // The first build embedded this root config: no build.rs touch, no full rebuild.
    assert!(
        text.contains("install: debug: embed: root config unchanged since the last build"),
        "{text}"
    );
    assert_eq!(
        read(&config),
        "[saengharness]\nautostart = \"true\"\nbackend = \"claude\"\n"
    );
}

/// The installed exe locked at copy time (2026-11-02: `os error 32` right after the stop): the
/// real install waits, the lock is released once it reports the retry, the exe is replaced.
#[cfg(windows)]
#[test]
#[ignore = "live: real release build + install into a temp dir; run with --ignored"]
fn install_waits_for_an_installed_exe_still_in_use() {
    use std::io::BufRead;
    use std::os::windows::fs::OpenOptionsExt;

    let _serial = serial();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    std::fs::create_dir_all(&dir).unwrap();
    let source = tmp.path().join("seed.toml");
    std::fs::write(&source, "[saengharness]\r\nautostart = \"\"\r\n").unwrap();
    let exe = dir.join("saengharness.exe");
    std::fs::write(&exe, "old").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&exe)
        .unwrap();

    let mut child = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root().join("xtask").join("Cargo.toml"))
        .args(["--", "install", "--dir"])
        .arg(&dir)
        .arg("--config")
        .arg(&source)
        .arg("--no-start")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut held = Some(held);
    let mut text = String::new();
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        println!("{line}");
        if line.contains("in use, retry 1") {
            held = None;
        }
        text.push_str(&line);
        text.push('\n');
    }
    assert!(child.wait().unwrap().success(), "{text}");
    assert!(held.is_none(), "the lock never hit the copy:\n{text}");
    assert!(text.contains("install: copied "), "{text}");
    assert_eq!(
        std::fs::metadata(&exe).unwrap().len(),
        std::fs::metadata(root().join("target/release/saengharness.exe"))
            .unwrap()
            .len()
    );
}

/// S10.32, owner 2026-11-09 (drain-then-swap): with `<dir>\saengharness.exe` running, the real
/// install stages the build as `saengharness.exe.new` and leaves the running process alone; a
/// second install replaces `.new`. The "bot" is `PING.EXE` copied in as `saengharness.exe` (the
/// install's process match is image name + path), so no real bot or Discord runs.
#[cfg(windows)]
#[test]
#[ignore = "live: real release build + install into a temp dir; run with --ignored"]
fn install_stages_beside_a_running_bot_and_a_rerun_replaces_the_stage() {
    let _serial = serial();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    std::fs::create_dir_all(&dir).unwrap();
    let source = tmp.path().join("seed.toml");
    std::fs::write(&source, "[saengharness]\r\nautostart = \"\"\r\n").unwrap();
    let exe = dir.join("saengharness.exe");
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::fs::copy(Path::new(&system).join(r"System32\PING.EXE"), &exe).unwrap();
    let original = std::fs::read(&exe).unwrap();
    // `-t` = until killed: the release build alone takes minutes (2026-11-09: a `-n 120` ping
    // died during the build, so the install took the copy path and started a real bot).
    let mut bot = Command::new(&exe)
        .args(["-t", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let (dir_s, source_s) = (dir.to_str().unwrap(), source.to_str().unwrap());
    // `--no-start` even here: a wrong branch must never boot a real bot (autostart task).
    let install = [
        "install",
        "--dir",
        dir_s,
        "--config",
        source_s,
        "--no-start",
    ];

    let (code, text) = xtask(&install);
    let first = (code, text.clone(), bot.try_wait().unwrap());
    let new = dir.join("saengharness.exe.new");
    let staged_len = std::fs::metadata(&new).map(|m| m.len()).ok();
    std::fs::write(&new, "older build").unwrap();
    let (code2, text2) = xtask(&install);
    let alive = bot.try_wait().unwrap();
    let _ = bot.kill();
    let _ = bot.wait();

    assert_eq!(first.0, Some(0), "{}", first.1);
    assert!(first.1.contains("install: update staged "), "{}", first.1);
    assert!(!first.1.contains("install: copied "), "{}", first.1);
    assert!(!first.1.contains("install: started "), "{}", first.1);
    assert!(first.2.is_none(), "the running bot was stopped");
    let built = std::fs::metadata(root().join("target/release/saengharness.exe"))
        .unwrap()
        .len();
    assert_eq!(staged_len, Some(built));
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        original,
        "running exe untouched"
    );
    assert!(
        read(&dir.join("config.toml")).contains("autostart"),
        "config still written"
    );
    assert_eq!(code2, Some(0), "{text2}");
    assert!(text2.contains("install: update staged "), "{text2}");
    assert!(alive.is_none(), "the second install stopped the bot");
    assert_eq!(
        std::fs::metadata(&new).unwrap().len(),
        built,
        "rerun replaced .new"
    );
    println!(
        "staged {built} bytes twice beside a running {}",
        exe.display()
    );
}

#[cfg(windows)]
#[test]
#[ignore = "live: real release build + install.ps1 into a temp dir; run with --ignored"]
fn install_ps1_seeds_ignores_the_local_file_then_reuses_the_saved_answers() {
    let _serial = serial();
    for exe in hosts() {
        seeds_then_reuses_the_saved_answers(&exe);
    }
}

#[cfg(windows)]
fn seeds_then_reuses_the_saved_answers(ps: &Path) {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state dir").join("install-last.json");
    let state_s = state.to_str().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    let src = tmp.path().join("src dir");
    std::fs::create_dir(&src).unwrap();
    let source = src.join("config.toml");
    std::fs::write(&source, "DISCORD_CHANNEL_ID = \"1\"\n[saengharness]\n").unwrap();
    // A leftover per-machine file in the install dir: ignored, left as it is.
    let local_text = "DISCORD_CHANNEL_ID = \"2\"\n[memory]\nport = 9\n";
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("config.local.toml"), local_text).unwrap();
    let script = root().join("install.ps1");
    let log = tmp.path().join("log dir").join("install.log");
    let (script_s, dir_s, source_s, log_s) = (
        script.to_str().unwrap(),
        dir.to_str().unwrap(),
        source.to_str().unwrap(),
        log.to_str().unwrap(),
    );
    let base = [
        script_s,
        "-NonInteractive",
        "-NoStart",
        "-StateFile",
        state_s,
        "-LogFile",
        log_s,
        "-Dir",
        dir_s,
    ];

    let (code, text) = powershell(
        ps,
        &[
            &base[..],
            &["-Config", source_s, "-Channel", "77", "-NoAutostart"],
        ]
        .concat(),
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("[OK] seeded"), "{text}");
    assert!(text.contains("[OK] root config: "), "{text}");
    assert!(!text.contains("config.local.toml"), "{text}");
    assert!(text.contains("[OK] done"), "{text}");
    assert!(text.contains("[OK] answers saved"), "{text}");
    // The debug log: every console line plus the xtask debug lines and the exit.
    let logged = read(&log);
    for want in [
        " INFO step 1/9: prerequisites",
        " DEBUG install: debug: plan: dir=",
        " DEBUG install: debug: build ok in ",
        " OK done",
        " INFO exit 0 after ",
    ] {
        assert!(
            logged.contains(want),
            "missing {want:?}
{logged}"
        );
    }
    // ConvertTo-Json spacing differs between 5.1 and 7.
    let saved: String = read(&state).split_whitespace().collect();
    assert!(saved.contains("\"Channel\":\"77\""), "{saved}");
    assert!(saved.contains("\"Autostart\":false"), "{saved}");
    assert_eq!(
        read(&dir.join("config.toml")),
        "DISCORD_CHANNEL_ID = \"77\"\n[saengharness]\nautostart = \"\"\n"
    );
    assert_eq!(read(&dir.join("config.local.toml")), local_text);

    // Rerun with no -Dir: the saved answers pick the folder, replace the config from the saved
    // -Config file (backed up; the saved channel lands on the fresh copy), keep autostart off.
    std::fs::write(
        dir.join("config.toml"),
        "edited = 1
",
    )
    .unwrap();
    let (code, text) = powershell(ps, &base[..7]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("[OK] using the saved answers"), "{text}");
    assert!(text.contains(&format!("[OK] folder: {dir_s}")), "{text}");
    assert!(text.contains("[OK] backup"), "{text}");
    assert!(text.contains("(autostart off)"), "{text}");
    assert_eq!(
        read(&dir.join("config.toml")),
        "DISCORD_CHANNEL_ID = \"77\"
[saengharness]
autostart = \"\"
"
    );
    // With -ReplaceConfig: backs the config up and reseeds; the saved channel lands on the fresh
    // copy.
    let (code, text) = powershell(
        ps,
        &[&base[..], &["-Config", source_s, "-ReplaceConfig"]].concat(),
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("[OK] backup"), "{text}");
    assert_eq!(
        read(&dir.join("config.toml")),
        "DISCORD_CHANNEL_ID = \"77\"\n[saengharness]\nautostart = \"\"\n"
    );
}

/// Dot-sources `install.ps1` (Main not run), swaps `Read-Host` for scripted answers, runs the
/// wizard as a dry run, and checks the pure helpers. `-Answers`: `|`-separated replies in order,
/// `<dir>` = `-Dir`, `<timeout>` = no key on a timed choice. `LOCALAPPDATA` = `-Dir`, so the
/// default folder is `<dir>\Saengharness`.
const DRIVE: &str = r#"param([string]$Script, [string]$Dir, [string]$State, [string]$Answers, [string]$Log)
$script:Queue = [Collections.Queue]@($Answers.Split('|') | ForEach-Object { if ($_ -eq '<dir>') { $Dir } else { $_ } })
function Read-Host([string]$Prompt, [switch]$AsSecureString) {
    $a = $script:Queue.Dequeue()
    Write-Host "$Prompt> $a"
    if ($AsSecureString) { $s = New-Object Security.SecureString; foreach ($c in $a.ToCharArray()) { $s.AppendChar($c) }; return $s }
    return $a
}
$env:LOCALAPPDATA = $Dir
. $Script -DryRun -StateFile $State -LogFile $Log
# After the dot-source: install.ps1 defines its own.
function Read-KeyWithin([string]$Prompt, [int]$Seconds) {
    $a = $script:Queue.Dequeue()
    Write-Host "$Prompt key> $a"
    if ($a -eq '<timeout>') { return $null }
    return $a
}
$script:Bound = @{ DryRun = [switch]$true }
$script:Relaunched = $false
$code = @(Main)[-1]
"left=$($script:Queue.Count) code=$code"
"path1=$(Add-PathEntry 'C:\a;%USERPROFILE%\b' 'C:\A\')"
"path2=$(Add-PathEntry 'C:\a;' 'D:\x')"
"choice=$(ConvertTo-Choice '' 3 2),$(ConvertTo-Choice ' 3 ' 3 1),$(ConvertTo-Choice '4' 3 1)"
$top = 'A = "1"' + "`r`n" + '[s]' + "`r`n" + 'B = "2"'
$under = '[s]' + "`n" + 'A = "1"'
"top=$(Get-TopKey $top 'A')|$(Get-TopKey $under 'A')|"
"#;

#[cfg(windows)]
#[test]
#[ignore = "live: install.ps1 wizard with scripted answers (dry run); run with --ignored"]
fn install_ps1_wizard_walks_every_step_with_typed_answers() {
    let _serial = serial();
    for ps in hosts() {
        wizard_fresh_saved_and_start_over(&ps);
    }
}

#[cfg(windows)]
fn wizard_fresh_saved_and_start_over(ps: &Path) {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("install-last.json");
    let text = drive(
        ps,
        tmp.path(),
        &state,
        // New flow: config 3 (create new) -> owner skip -> backend claude -> token (step 4/9)
        // -> channel -> autostart -> PATH -> go.
        "x|2|<dir>|9|3||2|tok-secret|abc|77|2||1",
    );
    for want in [
        "[!] type a number 1-3",
        "[!] digits only",
        "token      (hidden)",
        "would set: DISCORD_BOT_TOKEN = (hidden)",
        "would set: DISCORD_CHANNEL_ID = \"77\"",
        "would set: [saengharness] backend = \"claude\"",
        "would set: [saengharness] autostart = \"\"",
        "left=0 code=0",
        r"path1=C:\a;%USERPROFILE%\b",
        r"path2=C:\a;D:\x",
        "choice=2,3,0",
        "top=1||",
    ] {
        assert!(text.contains(want), "missing {want:?}\n{text}");
    }
    assert!(
        !text.contains("would set: DISCORD_BOT_TOKEN = \"tok-secret\""),
        "{text}"
    );
    assert!(!state.exists(), "dry run saved answers");
    // Every typed answer and every step lands in the log; the token never does.
    let logged = read(&tmp.path().join("install.log"));
    for want in [
        " DEBUG answer: no saved answers = 2 (choose each step)",
        " DEBUG answer: Folder (type or paste) = ",
        " DEBUG answer: step 3/9: config = 3",
        " DEBUG answer: Discord bot token = (given, hidden)",
        " WARN type a number 1-3",
        " DEBUG xtask: install --dir ",
        " INFO step 9/9: installing",
    ] {
        assert!(
            logged.contains(want),
            "missing {want:?}
{logged}"
        );
    }
    assert!(!logged.contains("tok-secret"), "{logged}");

    // Saved answers, `1` (use them): folder, config, channel, autostart and PATH filled, so only
    // the token step (Enter = keep what the seed config has) and go/cancel ask.
    let seed = tmp.path().join("seed.toml");
    std::fs::write(&seed, "[saengharness]\n").unwrap();
    let saved = format!(
        r#"{{"Dir": {:?}, "Config": {:?}, "New": false, "Channel": "55", "Owner": "",
            "Backend": "", "Autostart": false, "AddPath": false}}"#,
        tmp.path().join("Saved Home").to_str().unwrap(),
        seed.to_str().unwrap()
    );
    std::fs::write(&state, saved).unwrap();
    let text = drive(ps, tmp.path(), &state, "1||1");
    for want in [
        "Saved answers (",
        "[OK] using the saved answers",
        "Saved Home",
        "would set: DISCORD_CHANNEL_ID = \"55\"",
        "would set: [saengharness] autostart = \"\"",
        "left=0 code=0",
    ] {
        assert!(text.contains(want), "missing {want:?}\n{text}");
    }
    // No key in 5 s on the saved answers: used, and nothing else asks (no go/cancel either).
    let text = drive(ps, tmp.path(), &state, "<timeout>");
    for want in [
        "-> no key in 5 s: installing with the saved answers",
        "Saved Home",
        "would set: DISCORD_CHANNEL_ID = \"55\"",
        "left=0 code=0",
    ] {
        assert!(
            text.contains(want),
            "missing {want:?}
{text}"
        );
    }
    // `2` (start over): every step asks again (new config, owner skipped, token kept empty,
    // backend 1 = anvil, the key since the Anvil rename).
    let text = drive(ps, tmp.path(), &state, "2|<dir>|3||1||77|1|2|1");
    assert!(text.contains("left=0 code=0"), "{text}");
    assert!(text.contains("  backend    anvil"), "{text}");
    assert!(!text.contains("using the saved answers"), "{text}");
    assert!(
        text.contains("would set: [saengharness] autostart = \"true\""),
        "{text}"
    );

    // No saved answers, no key in 5 s: every default (folder `<LOCALAPPDATA>\Saengharness`, the repo
    // config, autostart on), no further question.
    std::fs::remove_file(&state).unwrap();
    let text = drive(ps, tmp.path(), &state, "<timeout>");
    let home = tmp.path().join("Wizard Home").join("Saengharness");
    for want in [
        "-> no key in 5 s: installing with the defaults".to_string(),
        format!("[OK] folder: {}", home.display()),
        "would set: [saengharness] autostart = \"true\"".to_string(),
        "left=0 code=0".to_string(),
    ] {
        assert!(
            text.contains(&want),
            "missing {want:?}
{text}"
        );
    }
    assert!(
        read(&tmp.path().join("install.log"))
            .contains(" DEBUG answer: no saved answers = timeout 5s"),
        "timeout not logged"
    );
}

/// A saved `Config` file that is gone (the clone was renamed or moved, owner 2026-12-04) is ignored
/// with a warning: the installed config.toml is kept; with none installed the defaults apply.
#[cfg(windows)]
#[test]
#[ignore = "live: install.ps1 wizard with scripted answers (dry run); run with --ignored"]
fn install_ps1_ignores_a_saved_config_file_that_is_gone() {
    let _serial = serial();
    for ps in hosts() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("install-last.json");
        let home = tmp.path().join("Saved Home");
        let gone = tmp.path().join("Old Clone").join("config.toml");
        let saved = format!(
            r#"{{"Dir": {:?}, "Config": {:?}, "New": false, "Channel": "", "Owner": "",
                "Backend": "", "Autostart": false, "AddPath": false}}"#,
            home.to_str().unwrap(),
            gone.to_str().unwrap()
        );
        std::fs::write(&state, saved).unwrap();
        let warned = format!(
            "[!] saved config file not found, ignored: {}",
            gone.display()
        );

        let text = drive(&ps, tmp.path(), &state, "<timeout>");
        assert!(text.contains(&warned), "{text}");
        assert!(text.contains("left=0 code=0"), "{text}");

        std::fs::create_dir(&home).unwrap();
        let installed = home.join("config.toml");
        std::fs::write(&installed, "[saengharness]\n").unwrap();
        let text = drive(&ps, tmp.path(), &state, "<timeout>");
        let kept = format!("[OK] config: keep {}", installed.display());
        for want in [warned.as_str(), kept.as_str(), "left=0 code=0"] {
            assert!(text.contains(want), "missing {want:?}\n{text}");
        }
        assert_eq!(read(&installed), "[saengharness]\n");
    }
}

/// Dot-sources `install.ps1`, fakes Git + Node as missing, answers the step 1 confirm with
/// `-Answer` (dry run: winget is never called) and prints what `Install-Prereqs` returned.
const PREREQS: &str = r#"param([string]$Script, [string]$Answer, [string]$Log)
function Read-Host([string]$Prompt) { Write-Host "$Prompt> $Answer"; return $Answer }
. $Script -DryRun -LogFile $Log
function Test-Prereq([string]$Id) { return $Id -notin @('Git.Git', 'OpenJS.NodeJS.LTS') }
"result=$(Install-Prereqs)"
"#;

#[cfg(windows)]
#[test]
#[ignore = "live: install.ps1 step 1 prerequisite prompt (dry run, real winget lookup); run with --ignored"]
fn install_ps1_offers_winget_for_the_missing_prerequisites() {
    for ps in hosts() {
        let tmp = tempfile::tempdir().unwrap();
        let drive = tmp.path().join("prereqs.ps1");
        std::fs::write(&drive, PREREQS).unwrap();
        let script = root().join("install.ps1");
        let run = |answer: &str| {
            let (code, text) = powershell(
                &ps,
                &[
                    drive.to_str().unwrap(),
                    "-Script",
                    script.to_str().unwrap(),
                    "-Answer",
                    answer,
                    "-Log",
                    tmp.path().join("install.log").to_str().unwrap(),
                ],
            );
            assert_eq!(code, Some(0), "{text}");
            text
        };
        let text = run("1");
        for want in [
            "[!] missing: Git, Node.js LTS",
            "step 1/9: install Git, Node.js LTS with winget?",
            "would run: winget install -e --id Git.Git",
            "would run: winget install -e --id OpenJS.NodeJS.LTS",
            "result=ok",
        ] {
            assert!(text.contains(want), "missing {want:?}\n{text}");
        }
        assert!(!text.contains("Rustlang.Rustup"), "{text}");
        let text = run("2");
        assert!(
            text.contains("result=ok") && !text.contains("would run"),
            "{text}"
        );
        let text = run("3");
        assert!(text.contains("result=cancel"), "{text}");
    }
}

#[cfg(windows)]
fn drive(ps: &Path, tmp: &Path, state: &Path, answers: &str) -> String {
    let drive = tmp.join("drive.ps1");
    std::fs::write(&drive, DRIVE).unwrap();
    let dir = tmp.join("Wizard Home");
    let script = root().join("install.ps1");
    let (code, text) = powershell(
        ps,
        &[
            drive.to_str().unwrap(),
            "-Script",
            script.to_str().unwrap(),
            "-Dir",
            dir.to_str().unwrap(),
            "-State",
            state.to_str().unwrap(),
            "-Answers",
            answers,
            "-Log",
            tmp.join("install.log").to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(!dir.exists(), "dry run created {}", dir.display());
    text
}

/// S10.35 (owner 2026-11-17; was "newest craft release" 2026-11-09, then the pin 2026-11-16):
/// every install builds craft-anything from `vendors/craft-anything-patched` first. A dry run
/// plans `cargo xtask craft-build` before the bot build and asks no release API (no network).
#[cfg(windows)]
#[test]
#[ignore = "live: a dry-run install through the real xtask; run with --ignored"]
fn install_plans_the_craft_build_from_the_vendored_source() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    let (code, text) = xtask(&[
        "install",
        "--dir",
        dir.to_str().unwrap(),
        "--new",
        "--dry-run",
    ]);
    assert_eq!(code, Some(0), "{text}");
    let craft = text
        .find("would build: cargo xtask craft-build (vendors/craft-anything-patched)")
        .expect(&text);
    let bot = text
        .find("would build: cargo build --release -p saengharness")
        .expect(&text);
    assert!(
        craft < bot,
        "craft-build must be planned before the bot build\n{text}"
    );
    // Owner 2026-12-04: rust-anything is the pinned release zip; no build step is planned.
    assert!(!text.contains("rust-anything-build"), "{text}");
    assert!(!text.contains("SAENGHARNESS_VENDOR_CRAFT"), "{text}");
    assert!(!dir.exists(), "dry run created {}", dir.display());
}

/// A `cargo` that reports the 2026-11-21 rustc OOM on the first bot build, then forwards every
/// call (craft-build, rust-anything, the retry) to `REAL_CARGO`. One line per call in
/// `FAKE_CARGO_RECORD`.
fn fake_cargo(dir: &Path) -> PathBuf {
    const SHIM: &str = r#"
use std::io::Write;
use std::process::Command;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let line = args.join(" ");
    let record = std::env::var("FAKE_CARGO_RECORD").unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&record)
        .unwrap();
    writeln!(file, "{line}").unwrap();
    let marker = std::env::var("FAKE_CARGO_MARKER").unwrap();
    if line.contains("build --release -p saengharness") && !std::path::Path::new(&marker).exists() {
        std::fs::write(&marker, b"").unwrap();
        eprintln!("   Compiling harness v0.1.0");
        eprintln!("memory allocation of 2359312 bytes failed");
        eprintln!("error: could not compile `harness` (lib)");
        std::process::exit(101);
    }
    let real = std::env::var("REAL_CARGO").unwrap();
    let status = Command::new(real).args(&args).status().unwrap();
    std::process::exit(status.code().unwrap_or(1));
}
"#;
    let src = dir.join("fake-cargo.rs");
    std::fs::write(&src, SHIM).unwrap();
    let exe = dir.join("fake-cargo.exe");
    let built = Command::new("rustc")
        .args(["--edition", "2021", "-o"])
        .arg(&exe)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    exe
}

/// The built xtask binary: `cargo run` resets `CARGO` for its child, and this smoke needs that
/// variable to point at the fake.
fn xtask_exe() -> PathBuf {
    let built = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", "xtask"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    root().join("target/debug/xtask.exe")
}

/// Owner 2026-11-21: a real install died of rustc OOM (`memory allocation of 2359312 bytes
/// failed`) and the console said only `could not compile`. The build runs at `--jobs 4` and a
/// rustc OOM retries once at `--jobs 2` with that cause on the console; the retry really builds.
#[cfg(windows)]
#[test]
#[ignore = "live: real release build + install into a temp dir; run with --ignored"]
fn install_retries_a_rustc_oom_at_two_jobs() {
    let _serial = serial();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness Home");
    let source = tmp.path().join("seed.toml");
    std::fs::write(&source, "[saengharness]\r\nautostart = \"\"\r\n").unwrap();
    let fake = fake_cargo(tmp.path());
    let record = tmp.path().join("calls.txt");
    let marker = tmp.path().join("oomed");
    let out = Command::new(xtask_exe())
        .args([
            "install",
            "--dir",
            dir.to_str().unwrap(),
            "--config",
            source.to_str().unwrap(),
            "--no-start",
        ])
        .env("CARGO", &fake)
        .env("REAL_CARGO", env!("CARGO"))
        .env("FAKE_CARGO_RECORD", &record)
        .env("FAKE_CARGO_MARKER", &marker)
        .output()
        .unwrap();
    let (code, text) = report("xtask install over a fake cargo that OOMs once", out);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("install: rustc ran out of memory; retrying the build with --jobs 2"),
        "{text}"
    );
    let calls = read(&record);
    let builds = calls
        .lines()
        .filter(|l| l.contains("build --release -p saengharness"))
        .collect::<Vec<_>>();
    assert_eq!(builds.len(), 2, "{calls}");
    assert!(builds[0].contains("--jobs 4"), "{calls}");
    assert!(builds[1].contains("--jobs 2"), "{calls}");
    assert!(
        text.contains("install: copied ") || text.contains("install: update staged "),
        "{text}"
    );
    assert!(
        std::fs::metadata(dir.join("saengharness.exe")).is_ok()
            || std::fs::metadata(dir.join("saengharness.exe.new")).is_ok(),
        "no exe installed\n{text}"
    );
}
