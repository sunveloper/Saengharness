use common::config::keys::{self, StrKey};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bot::lifecycle::{BootError, wiring};
use clap::builder::PossibleValuesParser;
use clap::{Parser, Subcommand};
use common::config::{self, repair};
use common::log::read;
use common::paths::{self, Paths};
use common::redact::{self, Redactor};
use common::store;
use common::{error_webhook, log};
use tracing::Level;

mod harness_builtins;

/// Error webhook username and its "Debug this error in" label.
const APP: &str = "Saengharness";
/// Discord webhook for ERROR reports; blank = off.
const ERROR_WEBHOOK_URL: StrKey = keys::SAENGHARNESS_ERROR_WEBHOOK_URL;
const LOG_LEVEL: StrKey = keys::SAENGHARNESS_LOG_LEVEL;

/// Discord bot with a built-in agent harness and memory service.
#[derive(Parser)]
#[command(name = "saengharness", version = bot::VERSION)]
struct Cli {
    /// Config file [default: $SAENGHARNESS_CONFIG, else config.toml beside the exe]
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Self-restart successor: wait for this old pid to exit before taking the lock.
    #[arg(long, hide = true, value_name = "PID")]
    wait_pid: Option<u32>,
    /// Windowless relaunch child (docs/lifecycle.md#hidden-start): never relaunches again.
    #[arg(long = "hidden-relaunch", hide = true)]
    hidden_relaunch: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Settings files.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Claude Code account dirs.
    ClaudeAccount {
        #[command(subcommand)]
        command: ClaudeAccountCommand,
    },
    /// Ops tasks.
    Diag {
        #[command(subcommand)]
        command: DiagCommand,
    },
    /// Context sandbox: keep big tool output out of a backend's context (docs/ctx.md).
    Ctx {
        #[command(subcommand)]
        command: CtxCommand,
    },
    /// Kept processes: named background processes the bot owns, alive across turns
    /// (docs/designs/agy-usage.md Part 2). Needs the `SAENGHARNESS_KEEP_*` turn env.
    Keep {
        #[command(subcommand)]
        command: KeepCommand,
    },
    /// Claude CLI hook commands (`--settings`); fail-open, always exit 0.
    Hook {
        #[command(subcommand)]
        command: HookCommand,
    },
    /// MCP servers the Claude CLI spawns (`--mcp-config`).
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Tray smoke host: the real tray loop plus one child tree, no bot (docs/tray.md).
    #[command(hide = true)]
    TrayHost {
        /// Shell command run as the child tree, e.g. `ping -n 60 127.0.0.1`.
        #[arg(long)]
        child: String,
    },
    /// Agent harness: `harness run --headless --session-id <id> ...` (docs/harness.md).
    #[command(disable_help_flag = true)]
    Harness {
        /// Passed through to the harness's own parser (`--help` included).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Tools embedded at build time (docs/craft.md#vendored-tools).
    Vendor {
        #[command(subcommand)]
        command: VendorCommand,
    },
}

#[derive(Subcommand)]
enum VendorCommand {
    /// Extract the embedded craft/REA bundles under the data dir and set
    /// `[craft]` / `[rea] command` (a VERSION marker keeps a current copy). REA still
    /// needs `node` on PATH at runtime.
    Extract {
        /// Data dir (default: the config's).
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Re-extract even when the VERSION marker is current.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum CtxCommand {
    /// Run a shell command (bash); big output is indexed, exit code passes through (124 = timeout).
    Run {
        /// What to look for in big output.
        #[arg(long)]
        intent: Option<String>,
        /// Seconds before the process tree is killed.
        #[arg(long, default_value_t = 120.0)]
        timeout: f64,
        /// The command as URL-safe base64 (what `hook ctx` emits).
        #[arg(long)]
        b64: Option<String>,
        /// The command: one part verbatim, several shell-joined.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Read a file through the sandbox.
    File {
        path: PathBuf,
        /// What to look for in the file.
        #[arg(long)]
        intent: String,
    },
    /// Search indexed output of this session.
    Search {
        #[arg(required = true)]
        queries: Vec<String>,
        /// Only this source id.
        #[arg(long)]
        source: Option<i64>,
    },
}

#[derive(Subcommand)]
enum KeepCommand {
    /// Start `<program> [args...]` as `<name>`: `keep start web --cwd app -- npm run dev`.
    Start {
        name: String,
        /// Working dir inside the thread's repo or a worktree (default: the turn cwd).
        #[arg(long)]
        cwd: Option<String>,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// This thread's kept processes.
    List,
    /// Stop `<name>` and forget it.
    Stop { name: String },
    /// The last lines of `<name>`'s log.
    Log {
        name: String,
        #[arg(long, default_value_t = 50)]
        tail: usize,
    },
}

#[derive(Subcommand)]
enum HookCommand {
    /// PreToolUse Bash: reroute a noisy command through `ctx run`.
    Ctx,
    /// SessionStart(compact): print this file.
    Compact { file: PathBuf },
    /// PreToolUse Bash rule check: deny an R4/R5/R6 command (`common::rule_hook`).
    Rule { context: PathBuf },
    /// PreToolUse Read gate: deny a whole-file read of a big file with newer memory notes.
    ReadGate { context: PathBuf },
}

#[derive(Subcommand)]
enum McpCommand {
    /// Gemini sub-agent through the agy CLI (tool `gemini_subagent`).
    Subagent,
    /// Repo memory: `mem_search` through the memory API, `outline`, `unfold`.
    Memory,
    /// Craft gateway: `craft_find` / `craft_schema` / `craft_call` over the resolved provider's
    /// server (`[craft]` or `[rea] command`).
    Craft,
}

#[derive(Subcommand)]
enum ClaudeAccountCommand {
    /// Prepare a config dir for another account: link shared dirs, copy settings.json.
    Prepare {
        dir: PathBuf,
        /// Dir to share from (default ~/.claude).
        #[arg(long)]
        source: Option<PathBuf>,
        /// Print the plan, write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Rename old setting names in config.toml, backing it up first.
    Migrate {
        /// Print the changes, write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum DiagCommand {
    /// Latest warnings and errors from the log, traces cut to their tail.
    Log {
        /// Records per file (0 = all).
        #[arg(short, default_value_t = 20)]
        n: usize,
        /// Minimum level.
        #[arg(long, default_value = "WARNING", ignore_case = true,
              value_parser = PossibleValuesParser::new(read::LEVELS))]
        level: String,
        /// Regex, case-insensitive, over the whole record.
        #[arg(long, value_name = "REGEX")]
        grep: Option<String>,
        /// "HH:MM" on the log's latest day, or "YYYY-MM-DD HH:MM".
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Log file, repeatable [default: saengharness.log in the data dir's logs/].
        #[arg(long, value_name = "FILE")]
        file: Vec<PathBuf>,
    },
    /// Every log record that mentions one job id, oldest first, with its time span.
    Job {
        id: String,
        /// Log file, repeatable, read in this order [default: saengharness.log.3 .. .1, saengharness.log].
        #[arg(long, value_name = "FILE")]
        file: Vec<PathBuf>,
    },
    /// One thread/channel: log records, session dir, db rows, claude CLI transcripts.
    Thread {
        channel: u64,
        /// Last log records and transcript rows shown (0 = all).
        #[arg(short, default_value_t = 40)]
        n: usize,
    },
    /// Records whose message starts with `<prefix>: ` (docs/logging.md feature prefixes).
    Feature {
        prefix: String,
        /// Last records shown (0 = all).
        #[arg(short, default_value_t = 40)]
        n: usize,
        /// Minimum level.
        #[arg(long, default_value = "INFO", ignore_case = true,
              value_parser = PossibleValuesParser::new(read::LEVELS))]
        level: String,
    },
    /// Feature hit counts from bot.db, least used first, plus the never-used names
    /// (docs/feature-usage.md).
    Usage {
        /// Window in days, counted back from today.
        #[arg(long, default_value_t = 30)]
        days: i64,
    },
    /// LLM token usage + cost from the bot.db `turn_usage` ledger; same flags as `!tokens`
    /// (docs/token-usage.md#report).
    Tokens {
        /// `--since today|<N>d|YYYY-MM-DD`, `--until`, `--backend`, `--model`, `--effort`,
        /// `--thread`, `--repo`, `--account`, `--status`, `--by <keys>`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        flags: Vec<String>,
    },
    /// What the Claude session-rollover handoff calls cost, from Claude's JSONL transcripts
    /// (docs/claude.md#handoff-usage).
    HandoffUsage {
        /// Projects dir, repeatable [default: ~/.claude/projects + every ~/.claude-N/projects].
        #[arg(long, value_name = "DIR")]
        root: Vec<PathBuf>,
        /// Keep handoffs on or after this day (YYYY-MM-DD).
        #[arg(long, value_name = "DAY")]
        since: Option<chrono::NaiveDate>,
        /// One line per handoff too.
        #[arg(long)]
        rows: bool,
    },
    /// Ping a CLI once per model x effort the dashboard offers, or fetch each Claude account's
    /// usage once (docs/dev-scripts.md#saengharness-diag-smoke). Costs real requests.
    Smoke {
        #[arg(value_parser = ["claude", "agy", "usage"])]
        what: String,
        /// Model key, repeatable [default: every model].
        #[arg(long)]
        model: Vec<String>,
        /// Effort, repeatable [default: every effort of the model].
        #[arg(long)]
        effort: Vec<String>,
        /// Claude profile dir, repeatable (claude, usage) [claude: the CLI's default account;
        /// usage: every account the bot sees].
        #[arg(long, value_name = "PATH")]
        dir: Vec<String>,
        /// Parallel pings.
        #[arg(long, default_value_t = 4)]
        jobs: usize,
        /// Seconds per ping [claude 120, agy 180].
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// The bot's main process, what runs under it, and leftover bot children with no running bot
    /// above them; exit 1 when any is left over (docs/dev-scripts.md#saengharness-diag-procs).
    Procs {
        /// Print prompt payloads whole (default: cut to 20 chars after -p/--prompt/--single).
        #[arg(long)]
        full: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(Command::Harness { args }) = cli.command {
        // In-process tools (craft, memory) log to the bot's file like `mcp` children do.
        let _log = init_tool_log("harness");
        harness_builtins::install();
        // Tools are built per turn from the resolved `--cwd`, not the process dir.
        let mut runner = harness::run::LlmRunner::from_env(Vec::new());
        runner.tools_for = Some(Box::new(|cwd| {
            harness::tools::all(cwd, std::env::home_dir().as_deref())
        }));
        runner.prompt_hook = Some(harness_builtins::prompt_hook());
        let code = harness::cli::main(args, &mut runner);
        return ExitCode::from(code);
    }
    if let Some(Command::TrayHost { child }) = cli.command {
        return tray_host(child);
    }
    if let Some(code) = tool(cli.command.as_ref()) {
        // A raw i32: `ctx run` passes through any exit code, Windows ones included.
        std::process::exit(code);
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // One line: every error message already names its file.
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// [`log::init_tool`] with every env value and the memory token redacted; error reports name the
/// process as `Saengharness <role>` (`harness`, `ctx`, `hook`, `mcp`).
fn init_tool_log(role: &str) -> Option<log::LogGuard> {
    let mut redactor = Redactor::from_settings(
        std::env::vars_os()
            // silent-ok: a non-UTF-8 env entry cannot be a redaction value
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))),
    );
    // silent-ok: no memory token in env means nothing to redact
    redactor.add_value(&std::env::var(bot::mcp_memory::TOKEN_ENV).unwrap_or_default());
    log::init_tool(
        redact::SharedRedactor::new(redactor),
        &format!("{APP} {role}"),
        env!("CARGO_PKG_VERSION"),
    )
}

/// `ctx`, `hook`, `mcp`: run by backends mid-turn, so no config file or lock; they log to the
/// bot's file only when env `SAENGHARNESS_LOGS_DIR` names it (`log::init_tool`). The exit code, or
/// `None` for any other command.
fn tool(command: Option<&Command>) -> Option<i32> {
    let command = command.filter(|command| {
        matches!(
            command,
            Command::Ctx { .. } | Command::Keep { .. } | Command::Hook { .. } | Command::Mcp { .. }
        )
    })?;
    let role = match command {
        Command::Ctx { .. } => "ctx",
        Command::Keep { .. } => "keep",
        Command::Hook { .. } => "hook",
        _ => "mcp",
    };
    // Dropped when `tool` returns, before `main`'s `process::exit`: queued reports are flushed.
    let _log = init_tool_log(role);
    use bot::ctx::cli::{self as ctx, CliEnv};
    let print = |text: &str| {
        let mut out = std::io::stdout().lock();
        // silent-ok: stdout closed by the backend mid-hook; nowhere left to report it
        let _ = out.write_all(text.as_bytes());
        // silent-ok: stdout closed by the backend mid-hook; nowhere left to report it
        let _ = out.flush();
    };
    let stdin = || {
        let mut buf = Vec::new();
        if let Err(e) = std::io::stdin().read_to_end(&mut buf) {
            tracing::warn!(error = %e, reason = "hook stdin unreadable, partial input used", "hook: stdin read failed");
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    let code = match command {
        Command::Ctx { command } => {
            let env = CliEnv::from_process();
            let (code, text) = match command {
                CtxCommand::Run {
                    intent,
                    timeout,
                    b64,
                    command,
                } => ctx::run(&env, intent.as_deref(), *timeout, b64.as_deref(), command),
                CtxCommand::File { path, intent } => ctx::file(&env, path, intent),
                CtxCommand::Search { queries, source } => ctx::search(&env, queries, *source),
            };
            print(&ctx::finish(&text));
            code
        }
        Command::Keep { command } => {
            use bot::keeper::api::{CliOp, cli};
            let op = match command {
                KeepCommand::Start { name, cwd, command } => CliOp::Start {
                    name: name.clone(),
                    cwd: cwd.clone(),
                    command: command.clone(),
                },
                KeepCommand::List => CliOp::List,
                KeepCommand::Stop { name } => CliOp::Stop(name.clone()),
                KeepCommand::Log { name, tail } => CliOp::Log {
                    name: name.clone(),
                    tail: *tail,
                },
            };
            let (code, text) = cli(&|key| std::env::var(key).ok(), &op);
            if code == 0 {
                print(&ctx::finish(&text));
            } else {
                eprintln!("{text}");
            }
            code
        }
        Command::Hook { command } => {
            match command {
                HookCommand::Ctx => print(&bot::ctx::hook::respond(&stdin(), &ctx::self_exe())),
                HookCommand::Compact { file } => match std::fs::read_to_string(file) {
                    Ok(text) => print(&text),
                    Err(e) => {
                        tracing::warn!(path = %file.display(), error = %e, "hook: compact file unreadable")
                    }
                },
                HookCommand::ReadGate { context } => print(&bot::read_gate::respond(
                    &stdin(),
                    context,
                    // silent-ok: no memory token in env means an empty token (gate fails open)
                    &std::env::var(bot::mcp_memory::TOKEN_ENV).unwrap_or_default(),
                    &bot::mcp_memory::CodegraphFolds,
                )),
                HookCommand::Rule { context } => {
                    print(&common::rule_hook::respond(&stdin(), context));
                }
            }
            0
        }
        Command::Mcp {
            command: McpCommand::Subagent,
        } => {
            let agy = bot::mcp_subagent::AgyCall::from_env();
            let served = bot::mcp_subagent::serve(
                std::io::stdin().lock(),
                std::io::stdout().lock(),
                &mut |prompt| agy.call(prompt),
            );
            i32::from(served.is_err())
        }
        Command::Mcp {
            command: McpCommand::Memory,
        } => {
            let served = bot::mcp_memory::serve(
                std::io::stdin().lock(),
                std::io::stdout().lock(),
                &bot::mcp_memory::Config::from_env(),
                &bot::mcp_memory::CodegraphFolds,
            );
            i32::from(served.is_err())
        }
        Command::Mcp {
            command: McpCommand::Craft,
        } => {
            let Some(mut gateway) = bot::craft::Gateway::from_env() else {
                eprintln!("saengharness mcp craft: {} not set", bot::craft::ARGV_ENV);
                return Some(2);
            };
            let served = bot::craft::serve(
                std::io::stdin().lock(),
                std::io::stdout().lock(),
                &mut gateway,
            );
            i32::from(served.is_err())
        }
        _ => return None,
    };
    Some(code)
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let config_file = paths::config_file(cli.config.as_deref())?;
    match cli.command {
        Some(Command::Config {
            command: ConfigCommand::Migrate { dry_run },
        }) => {
            for line in config::migrate::run(&config_file, dry_run)? {
                println!("{line}");
            }
        }
        Some(Command::Diag {
            command:
                DiagCommand::Log {
                    n,
                    level,
                    grep,
                    since,
                    file,
                },
        }) => {
            let grep = grep.map(|pattern| read::grep(&pattern)).transpose()?;
            let filter = read::Filter {
                level,
                grep,
                since,
                n,
            };
            diag_log(&config_file, file, &filter)?;
        }
        Some(Command::ClaudeAccount {
            command:
                ClaudeAccountCommand::Prepare {
                    dir,
                    source,
                    dry_run,
                },
        }) => claude_account_prepare(&dir, source, dry_run)?,
        Some(Command::Vendor {
            command: VendorCommand::Extract { data_dir, force },
        }) => {
            let (_guard, _settings, paths) = boot(&config_file)?;
            let dir = data_dir.clone().unwrap_or_else(|| paths.data_dir.clone());
            let changed =
                bot::vendored::install_with(bot::vendored::BUNDLES, &dir, &config_file, force);
            println!(
                "vendored: {changed} bundle(s) (re)extracted into {}",
                dir.join("vendor").display()
            );
        }
        Some(Command::Diag {
            command: DiagCommand::Job { id, file },
        }) => diag_job(&config_file, file, &id)?,
        Some(Command::Diag {
            command: DiagCommand::Thread { channel, n },
        }) => diag_thread(&config_file, channel, n)?,
        Some(Command::Diag {
            command: DiagCommand::Feature { prefix, n, level },
        }) => diag_feature(&config_file, &prefix, n, &level)?,
        Some(Command::Diag {
            command: DiagCommand::Usage { days },
        }) => diag_usage(&config_file, days)?,
        Some(Command::Diag {
            command: DiagCommand::Tokens { flags },
        }) => diag_tokens(&config_file, &flags.join(" "))?,
        Some(Command::Diag {
            command: DiagCommand::HandoffUsage { root, since, rows },
        }) => diag_handoff_usage(root, since, rows)?,
        Some(Command::Diag {
            command:
                DiagCommand::Smoke {
                    what,
                    model,
                    effort,
                    dir,
                    jobs,
                    timeout,
                },
        }) => diag_smoke(&config_file, &what, &model, &effort, &dir, jobs, timeout)?,
        Some(Command::Diag {
            command: DiagCommand::Procs { full },
        }) => diag_procs(&config_file, full)?,
        // Handled by `main` / `tool` before config resolution.
        Some(
            Command::Ctx { .. }
            | Command::Keep { .. }
            | Command::Hook { .. }
            | Command::Mcp { .. }
            | Command::TrayHost { .. }
            | Command::Harness { .. },
        ) => {}
        None => {
            let (_guard, settings, paths) = boot(&config_file)?;
            // A visible console of its own (logon task, double-click) is a Windows Terminal tab
            // no hide reaches: start again windowless, before the tray, lock or job (Open 24).
            let show = bot::lifecycle::BootSettings::from_settings(&settings).show_tool_consoles;
            if bot::lifecycle::relaunch_hidden_if_shown(show, cli.hidden_relaunch) {
                return Ok(());
            }
            // Old harness keys fill the default profiles repair added (docs/harness.md#profiles);
            // a failure leaves those keyless, never blocks the boot.
            if let Err(error) = bot::profiles::seed(&config_file, &settings) {
                tracing::warn!(%error, "boot: profile seed failed");
            }
            // The retired `[harness] openai_*` keys fill profile `openai`, then go
            // (docs/harness.md#profiles).
            if let Err(error) = bot::profiles::migrate_flat(&config_file) {
                tracing::warn!(%error, "boot: retired key migration failed");
            }
            // `[orchestrator] merge_command` / `worktree_root` are retired: drop them.
            if let Err(error) = bot::profiles::migrate_orchestrator_keys(&config_file) {
                tracing::warn!(%error, "boot: orchestrator retired key removal failed");
            }
            // DeepSeek's legacy Flash id moves to `deepseek-flash` (docs/config.md#deepseek-flash-id).
            if let Err(error) = bot::profiles::migrate_flash_id(&config_file) {
                tracing::warn!(%error, "boot: deepseek flash id migration failed");
            }
            // DeepSeek providers without peak keys get the old gate's hours (docs/dispatch.md#peak-gate).
            if let Err(error) = bot::profiles::seed_peak(&config_file) {
                tracing::warn!(%error, "boot: peak seed failed");
            }
            // Tools embedded at build time (docs/craft.md#vendored-tools): extract under the
            // data dir and point [craft]/[rea] command at the fresh copies (only a version
            // change writes; a command blanked by hand stays off until then).
            bot::vendored::install(&paths.data_dir, &config_file);
            // Every process the bot spawns from here on dies with it (docs/process.md).
            common::process::join_bot_job();
            let wait_pid = cli.wait_pid;
            // The tray pumps on this (main) thread; the bot runs on the host's "bot" thread.
            let hosted = bot::tray::host(move || -> anyhow::Result<Result<(), BootError>> {
                // Dropped ahead of `_guard`, so shutdown lines still reach the log file.
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let settings = std::sync::Arc::new(settings);
                let env =
                    wiring::Env::production(settings.clone(), &paths, runtime.handle().clone());
                let usage_db = paths.db.clone();
                // Built after the lock + token check (opens bot.db stores).
                Ok(runtime.block_on(bot::lifecycle::run_with(
                    &settings,
                    &paths,
                    wait_pid,
                    Some(Box::new(move || {
                        // Production only: tests never install, so their hits stay no-ops.
                        match common::store::open(&usage_db, &[bot::MIGRATIONS]) {
                            Ok(conn) => bot::feature_usage::install(
                                bot::feature_usage::FeatureUsage::new(conn),
                            ),
                            Err(error) => {
                                tracing::warn!(%error, "feature-usage: store not opened");
                            }
                        }
                        wiring::build(env)
                    })),
                )))
            });
            let Some(booted) = hosted else {
                tracing::info!("tray: exit; process ends");
                return Ok(());
            };
            if let Err(err) = booted? {
                match err {
                    BootError::AlreadyRunning => tracing::warn!("{err}"),
                    _ => tracing::error!("{err}"),
                }
                return Err(err.into());
            }
            tracing::info!(code = 0, "process: exit");
        }
    }
    Ok(())
}

/// `tray-host --child <cmd>`: the real tray loop and menu handler with one registered child
/// tree in the bot job instead of the bot; Exit kills the tree and the process ends, and so
/// does a hard kill. Only the tray smoke runs it (docs/tray.md).
fn tray_host(child: String) -> ExitCode {
    use common::process::{
        ChildRegistry, ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command,
    };
    use std::sync::{Arc, Weak};

    struct Host {
        children: ChildRegistry,
    }
    impl bot::tray::TrayTarget for Host {
        fn tray_exit(&self) {
            self.children.kill_all_active();
        }
        fn tray_restart(&self) -> std::io::Result<()> {
            Err(std::io::Error::other("tray-host has no restart"))
        }
    }

    // As the bot does: the child gets no job of its own; this one takes it down on any exit.
    common::process::join_bot_job();
    let hosted = bot::tray::host(move || {
        let program = Program::RepoTestCommand(child);
        let spec = SpawnSpec {
            program: &program,
            inputs: &ProgramInputs::default(),
            args: Vec::new(),
            cwd: None,
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        };
        let mut process = std_command(&spec)
            .map_err(|error| error.to_string())
            .and_then(|mut command| command.spawn().map_err(|error| error.to_string()))?;
        let host = Arc::new(Host {
            children: ChildRegistry::new(),
        });
        host.children.add(process.id());
        println!("tray-host: child {}", process.id());
        bot::tray::attach(Arc::downgrade(&host) as Weak<dyn bot::tray::TrayTarget>);
        process.wait().map_err(|error| error.to_string())?;
        Ok::<(), String>(())
    });
    match hosted {
        Some(Err(error)) => {
            eprintln!("tray-host: {error}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

/// `diag log`: docs/dev-scripts.md "saengharness diag log". No `files`: the data dir's log.
fn diag_log(config_file: &Path, files: Vec<PathBuf>, filter: &read::Filter) -> anyhow::Result<()> {
    let files = if files.is_empty() {
        let settings = config::load(config_file, config::process_env())?;
        let logs = Paths::from_settings(config_file, &settings).logs_dir;
        vec![logs.join(log::LOG_FILE)]
    } else {
        files
    };
    let files: Vec<PathBuf> = files.into_iter().filter(|path| path.is_file()).collect();
    if files.is_empty() {
        anyhow::bail!("no log file found");
    }
    for path in files {
        let bytes =
            std::fs::read(&path).map_err(|err| anyhow::anyhow!("{}: {err}", path.display()))?;
        let records = read::parse(&String::from_utf8_lossy(&bytes));
        let picked = read::select(&records, filter);
        println!("== {}: {} record(s)", path.display(), picked.len());
        for record in picked {
            println!("{}", read::render(record, ""));
        }
    }
    Ok(())
}

/// The data dir's paths, settings loaded read-only (no repair).
fn diag_paths(config_file: &Path) -> anyhow::Result<Paths> {
    let settings = config::load(config_file, config::process_env())?;
    Ok(Paths::from_settings(config_file, &settings))
}

/// Records of `files` in order; none given: the data dir's rotated set, oldest first. Missing
/// files are skipped.
fn log_records(config_file: &Path, files: Vec<PathBuf>) -> anyhow::Result<Vec<read::Record>> {
    let files = if files.is_empty() {
        read::rotated(&diag_paths(config_file)?.logs_dir.join(log::LOG_FILE))
    } else {
        files
    };
    let mut records = Vec::new();
    for path in files.iter().filter(|path| path.is_file()) {
        let bytes =
            std::fs::read(path).map_err(|err| anyhow::anyhow!("{}: {err}", path.display()))?;
        records.extend(read::parse(&String::from_utf8_lossy(&bytes)));
    }
    Ok(records)
}

fn print_records(records: &[&read::Record]) {
    for record in records {
        println!("{}", read::render(record, ""));
    }
}

/// `diag job`: docs/dev-scripts.md "saengharness diag job".
fn diag_job(config_file: &Path, files: Vec<PathBuf>, id: &str) -> anyhow::Result<()> {
    let records = log_records(config_file, files)?;
    let word = read::id_regex(id);
    let picked = read::pick(&records, 0, |r| read::mentions(r, &word));
    let Some(span) = read::span(&picked) else {
        anyhow::bail!("no log lines for job {id}");
    };
    println!("== job {id}: {} record(s)", picked.len());
    print_records(&picked);
    println!("{span}");
    Ok(())
}

/// `diag feature`: docs/dev-scripts.md "saengharness diag feature".
fn diag_feature(config_file: &Path, prefix: &str, n: usize, level: &str) -> anyhow::Result<()> {
    let records = log_records(config_file, Vec::new())?;
    let floor = read::Filter {
        level: level.to_owned(),
        n: 0,
        ..read::Filter::default()
    };
    let leveled: Vec<read::Record> = read::select(&records, &floor)
        .into_iter()
        .cloned()
        .collect();
    let picked = read::pick(&leveled, n, |r| read::has_feature(r, prefix));
    if picked.is_empty() {
        anyhow::bail!("no log lines for feature {prefix}");
    }
    println!("== feature {prefix}: {} record(s)", picked.len());
    print_records(&picked);
    Ok(())
}

/// `diag usage`: docs/feature-usage.md.
fn diag_usage(config_file: &Path, days: i64) -> anyhow::Result<()> {
    let paths = diag_paths(config_file)?;
    if !paths.db.is_file() {
        anyhow::bail!("no db at {}", paths.db.display());
    }
    let usage = bot::feature_usage::FeatureUsage::new(store::open_read_only(&paths.db)?);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let rows = usage.rows(now - days.max(1).saturating_sub(1) * 86_400);
    let known = bot::feature_usage::known();
    print!(
        "{}",
        bot::feature_usage::render(&rows, &known, days, usage.first_day().as_deref())
    );
    Ok(())
}

/// `diag tokens`: docs/token-usage.md#report.
fn diag_tokens(config_file: &Path, flags: &str) -> anyhow::Result<()> {
    use bot::usage_report::{parse, render, report};
    let query = parse(flags, chrono::Local::now(), None).map_err(anyhow::Error::msg)?;
    let paths = diag_paths(config_file)?;
    if !paths.db.is_file() {
        anyhow::bail!("no db at {}", paths.db.display());
    }
    // Read only: pricing is already on each row.
    let ledger =
        bot::turn_usage::Ledger::new(store::open_read_only(&paths.db)?, Default::default());
    let rows = ledger.rows(query.since);
    println!("{}", render(&report(&rows, &query), &query));
    Ok(())
}

/// `claude-account prepare`: docs/dev-scripts.md#saengharness-claude-account-prepare.
fn claude_account_prepare(
    dir: &Path,
    source: Option<PathBuf>,
    dry_run: bool,
) -> anyhow::Result<()> {
    let source = match source {
        Some(source) => source,
        None => std::env::home_dir()
            .ok_or_else(|| anyhow::anyhow!("no home dir; pass --source"))?
            .join(".claude"),
    };
    let target = std::path::absolute(dir)?;
    let lines =
        bot::claude::account::prepare(&source, &target, dry_run).map_err(anyhow::Error::msg)?;
    println!("{}", lines.join("\n"));
    Ok(())
}

/// `diag procs`: docs/dev-scripts.md#saengharness-diag-procs.
fn diag_procs(config_file: &Path, full: bool) -> anyhow::Result<()> {
    use bot::diag_procs as dp;
    let settings = config::load(config_file, config::process_env())?;
    let paths = common::paths::Paths::from_settings(config_file, &settings);
    let home = std::env::home_dir();
    let exe_dir = std::env::current_exe()?.parent().map(Path::to_path_buf);
    let inputs = bot::backends::program_inputs(&settings, exe_dir.as_deref(), home.as_deref());
    let markers = dp::markers(&bot::session::sessions_dir(&paths.data_dir), &inputs);
    let procs = dp::census(&std::env::temp_dir()).map_err(anyhow::Error::msg)?;
    let report = dp::classify(&procs, &markers, std::process::id());
    print!("{}", dp::render(&report, full));
    if !report.leftovers.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

/// `diag smoke`: docs/dev-scripts.md#saengharness-diag-smoke.
fn diag_smoke(
    config_file: &Path,
    what: &str,
    models: &[String],
    efforts: &[String],
    dirs: &[String],
    jobs: usize,
    timeout: Option<u64>,
) -> anyhow::Result<()> {
    use bot::diag_smoke as ds;
    let settings = config::load(config_file, config::process_env())?;
    let home = std::env::home_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;
    let exe_dir = std::env::current_exe()?.parent().map(Path::to_path_buf);
    let inputs = bot::backends::program_inputs(&settings, exe_dir.as_deref(), Some(&home));
    if what == "usage" {
        return diag_smoke_usage(&settings, &home, dirs);
    }
    let claude = what == "claude";
    let table: Vec<(&str, &[&str])> = if claude {
        bot::claude::profile::CLAUDE_MODEL_CHOICES
            .iter()
            .map(|m| (m.key, m.efforts))
            .collect()
    } else {
        bot::agy::profile::MODELS
            .iter()
            .map(|m| (m.id, m.efforts))
            .collect()
    };
    let combos = ds::combos(&table, models, efforts);
    if combos.is_empty() {
        anyhow::bail!("no model x effort combo matches the filters");
    }
    let targets = ds::targets(if claude { dirs } else { &[] }, &combos);
    let timeout = std::time::Duration::from_secs(timeout.unwrap_or(if claude { 120 } else { 180 }));
    let cwd = ds::TempDir::new("saengharness-smoke")?;
    let program = if claude {
        common::process::Program::Claude
    } else {
        common::process::Program::Agy
    };
    let agy_timeout_ms = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
    let ping = |t: &ds::Target| -> (bool, String) {
        let once = || {
            let (args, env, stdin) = if claude {
                let env = t
                    .dir
                    .as_ref()
                    .map(|d| vec![("CLAUDE_CONFIG_DIR".to_string(), d.clone())])
                    // silent-ok: Option: no --dir = the CLI's default account
                    .unwrap_or_default();
                (
                    bot::claude::usage::warmup_args(&t.model, &t.effort),
                    env,
                    None,
                )
            } else {
                let mut flags = vec!["--model".to_string(), t.model.clone()];
                if !t.effort.is_empty() {
                    flags.extend(["--effort".to_string(), t.effort.clone()]);
                }
                let args = bot::agy::build_args(agy_timeout_ms, &flags, None);
                (args, Vec::new(), Some(bot::agy::stdin_line("ping")))
            };
            // agy's own `--print-timeout` fires first; 30 s on top for its exit.
            let wall = timeout + std::time::Duration::from_secs(if claude { 0 } else { 30 });
            let (code, out, err) = ds::run_capture(
                &program,
                &inputs,
                &args,
                &env,
                stdin.as_deref(),
                cwd.path(),
                wall,
            );
            if claude {
                ds::claude_verdict(code, &out, &err)
            } else {
                ds::agy_verdict(code, &out, &err)
            }
        };
        let (ok, detail) = once();
        if !claude && !ok && ds::transient(&detail) {
            let (ok, detail) = once();
            return (ok, format!("(retried) {detail}"));
        }
        (ok, detail)
    };
    // ponytail: one thread per chunk of `jobs`; fine for the <= 25 pings the tables give.
    let mut results = Vec::new();
    for chunk in targets.chunks(jobs.max(1)) {
        let done: Vec<(bool, String)> = std::thread::scope(|s| {
            let handles: Vec<_> = chunk.iter().map(|t| s.spawn(|| ping(t))).collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or((false, "ping thread panicked".into())))
                .collect()
        });
        results.extend(done);
    }
    for (t, (ok, detail)) in targets.iter().zip(&results) {
        println!("{}", ds::line(t, *ok, detail));
    }
    let failed = results.iter().filter(|(ok, _)| !ok).count();
    println!("{}/{} ok", targets.len() - failed, targets.len());
    if failed > 0 {
        anyhow::bail!("{failed} of {} ping(s) failed", targets.len());
    }
    Ok(())
}

/// `diag smoke usage`: one real fetch per account on a throwaway cache, then a within-TTL
/// re-read that must make no HTTP call.
fn diag_smoke_usage(
    settings: &config::Settings,
    home: &Path,
    dirs: &[String],
) -> anyhow::Result<()> {
    use bot::claude::usage::{self, UsageFetcher, UsageHttp};
    use bot::diag_smoke as ds;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counting(usage::ReqwestUsageHttp, Arc<AtomicUsize>);
    impl UsageHttp for Counting {
        fn get(&self, url: &str, headers: &[(&str, String)]) -> usage::HttpReply {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.get(url, headers)
        }
    }
    let tmp = ds::TempDir::new("saengharness-smoke-usage")?;
    let db = || store::open(&tmp.path().join("smoke.db"), &[bot::MIGRATIONS]);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let http = Counting(
        usage::ReqwestUsageHttp::new(rt.handle().clone()),
        calls.clone(),
    );
    let fetcher = UsageFetcher::new(Arc::new(http), db()?, UsageFetcher::monotonic());
    let accounts = bot::claude::account::Accounts::new(
        home.to_path_buf(),
        bot::claude::account::AccountSettings::from_settings(settings),
        db()?,
        Default::default(),
    );
    let dirs = if dirs.is_empty() {
        accounts.account_dirs()
    } else {
        dirs.to_vec()
    };
    println!("TTL={}s", usage::CACHE_TTL_S);
    let mut results = Vec::new();
    let mut first_token = None;
    for dir in &dirs {
        let label = accounts.account_email(dir).unwrap_or_else(|| dir.clone());
        let Some(token) = usage::oauth_token(dir) else {
            results.push((label, Err("no OAuth token".to_string())));
            continue;
        };
        let started = std::time::Instant::now();
        let result = fetcher.fetch(&token).map(|data| {
            (
                bot::claude::account::Accounts::plan_of(dir),
                ds::utilization(&data, "five_hour"),
                ds::utilization(&data, "seven_day"),
                started.elapsed().as_millis(),
            )
        });
        if result.is_ok() && first_token.is_none() {
            first_token = Some(token);
        }
        results.push((label, result.map_err(|e| e.to_string())));
    }
    let cache_calls = first_token.map_or(0, |token| {
        let before = calls.load(Ordering::SeqCst);
        let _ = fetcher.fetch(&token); // silent-ok: only the HTTP count matters here
        calls.load(Ordering::SeqCst) - before
    });
    let (code, lines) = ds::usage_summary(&results, cache_calls);
    lines.iter().for_each(|l| println!("{l}"));
    println!("HTTP calls: {}", calls.load(Ordering::SeqCst));
    if code != 0 {
        anyhow::bail!("usage smoke failed");
    }
    Ok(())
}

/// `diag handoff-usage`: docs/claude.md#handoff-usage.
fn diag_handoff_usage(
    mut roots: Vec<PathBuf>,
    since: Option<chrono::NaiveDate>,
    rows: bool,
) -> anyhow::Result<()> {
    use bot::claude::handoff_usage::{default_roots, row_line, scan, summarize};
    if let Some(missing) = roots.iter().find(|root| !root.is_dir()) {
        anyhow::bail!("no such dir: {}", missing.display());
    }
    if roots.is_empty() {
        let home = std::env::home_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;
        roots = default_roots(&home);
    }
    let since = since.map(|day| day.format("%Y-%m-%d").to_string());
    let found = scan(&roots, since.as_deref());
    if found.is_empty() {
        anyhow::bail!("no handoff found");
    }
    if rows {
        found.iter().for_each(|r| println!("{}", row_line(r)));
    }
    println!("{}", summarize(&found).join("\n"));
    Ok(())
}

/// `diag thread`: docs/dev-scripts.md "saengharness diag thread".
fn diag_thread(config_file: &Path, channel: u64, n: usize) -> anyhow::Result<()> {
    let paths = diag_paths(config_file)?;
    let id = channel.to_string();
    let mut found = 0;
    // Printed only when something was found: an unknown id gets the one error line alone.
    let mut out: Vec<String> = Vec::new();
    macro_rules! say {
        ($($arg:tt)*) => { out.push(format!($($arg)*)) };
    }

    let records = log_records(config_file, Vec::new())?;
    let word = read::id_regex(&id);
    let picked = read::pick(&records, n, |r| read::mentions(r, &word));
    found += picked.len();
    say!("== log: {} record(s) mentioning {id}", picked.len());
    picked.iter().for_each(|r| say!("{}", read::render(r, "")));

    let session = paths.data_dir.join("sessions").join(&id);
    match read::session_files(&session) {
        Ok(lines) => {
            found += 1;
            say!(
                "== session dir {}: {} entry(s)",
                session.display(),
                lines.len()
            );
            lines.iter().for_each(|line| say!("{line}"));
        }
        Err(err) => say!("== session dir {}: {err}", session.display()),
    }

    say!("== db {}", paths.db.display());
    let channel = i64::try_from(channel)?;
    match paths.db.is_file().then(|| store::open_read_only(&paths.db)) {
        None => say!("  (no db)"),
        Some(Err(err)) => say!("  (unreadable: {err})"),
        Some(Ok(conn)) => {
            for (table, rows) in [
                ("transcript", read::transcript_rows(&conn, channel, n)),
                ("pending_jobs", read::pending_rows(&conn, channel)),
            ] {
                match rows {
                    Ok(rows) => {
                        found += rows.len();
                        say!("== {table}: {} row(s)", rows.len());
                        rows.iter().for_each(|row| say!("{row}"));
                    }
                    Err(err) => say!("== {table}: {err}"),
                }
            }
        }
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|home| !home.is_empty());
    match home {
        Some(home) => {
            let lines = read::claude_transcripts(Path::new(&home), &id);
            found += lines.len();
            say!("== claude transcripts: {} file(s)", lines.len());
            lines.iter().for_each(|line| say!("{line}"));
        }
        None => say!("== claude transcripts: no USERPROFILE or HOME"),
    }

    if found == 0 {
        anyhow::bail!(
            "nothing found for channel {id} (no log lines, session dir, db rows or claude transcripts)"
        );
    }
    println!(
        "{}",
        out.join(
            "
"
        )
    );
    Ok(())
}

/// Settings, redaction, error webhook, log file: docs/logging.md "Boot wiring".
fn boot(config_file: &Path) -> anyhow::Result<(log::LogGuard, config::Settings, Paths)> {
    let (loaded, early) = log::capture(|| {
        repair::bootstrap(config_file, &repair::embedded())?;
        config::load(config_file, config::process_env())
    });
    let settings = match loaded {
        Ok(settings) => settings,
        Err(err) => {
            // No log file yet: what the load logged goes to stderr ahead of the error.
            for event in early {
                eprintln!("{}", event.text);
            }
            anyhow::bail!(
                "{err}
Fix it and start again."
            );
        }
    };
    let paths = Paths::from_settings(config_file, &settings);
    let env = std::env::vars_os()
        // silent-ok: a non-UTF-8 env entry cannot be a redaction value
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
    let files = settings
        .file_values()
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
    redact::global().replace(Redactor::from_settings(env.chain(files)));
    let webhook = error_webhook::install(
        &settings.str(ERROR_WEBHOOK_URL),
        APP,
        env!("CARGO_PKG_VERSION"),
        redact::global().clone(),
        Some(&paths.logs_dir),
    )?;
    let level_text = settings.str(LOG_LEVEL);
    let level = log::parse_level(&level_text);
    let guard = log::init(
        &paths.logs_dir,
        level.unwrap_or(Level::INFO),
        redact::global().clone(),
        webhook,
    )?;
    log::replay(early);
    match level {
        Some(level) => tracing::info!(%level, "boot: log level"),
        None => tracing::warn!(
            key = %LOG_LEVEL,
            value = %level_text,
            fallback = "info",
            reason = "not debug, info, warn or error",
            "boot: log level"
        ),
    }
    Ok((guard, settings, paths))
}
#[cfg(test)]
mod tests {
    //! The `ctx` / `hook` / `mcp` dispatch ([`tool`]). `main` leaves it through
    //! `std::process::exit`, which on Windows is `ExitProcess` and skips the profile runtime's
    //! at-exit flush, so a spawned `saengharness` leaves no coverage for those arms. Each case
    //! therefore re-runs this unit-test exe on [`tool_child`], which calls `tool` in its own
    //! process, returns normally (the flush runs) and prints the code it got. The real exe's
    //! own exit codes are driven by `tests/ctx_cli.rs` and `tests/smoke_root_cli.rs`.
    use super::*;
    use std::process::{Command as Proc, Stdio};

    /// The JSON argv [`tool_child`] parses; unset = the test does nothing.
    const ARGV_ENV: &str = "SAENGHARNESS_TEST_TOOL_ARGV";
    /// Printed by [`tool_child`] ahead of the code `tool` returned.
    const CODE_MARK: &str = "TOOL_CODE=";
    const TOKEN: &str = "memory-token-0123456789abcdef";

    /// Re-run target of [`run_tool`]: `tool` on the argv in env, its code on stdout.
    #[test]
    fn tool_child() {
        let Ok(raw) = std::env::var(ARGV_ENV) else {
            return;
        };
        let argv: Vec<String> = serde_json::from_str(&raw).unwrap();
        let cli = Cli::try_parse_from(std::iter::once("saengharness".to_owned()).chain(argv))
            .expect("argv parses");
        match tool(cli.command.as_ref()) {
            Some(code) => println!("\n{CODE_MARK}{code}"),
            None => println!("\n{CODE_MARK}none"),
        }
    }

    struct Ran {
        /// The code `tool` returned.
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    /// `tool` on `argv` in a fresh process with `stdin` piped in and `env` set on top of the
    /// host env minus what a bot or harness turn leaks (log redirect, memory API, ctx, craft).
    fn run_tool(argv: &[&str], stdin: &str, env: &[(&str, &str)]) -> Ran {
        use std::io::Write as _;
        let mut child = Proc::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "tests::tool_child",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(ARGV_ENV, serde_json::to_string(argv).unwrap())
            .env_remove(common::log::LOGS_DIR_ENV)
            .env_remove(bot::mcp_memory::URL_ENV)
            .env_remove(bot::mcp_memory::TOKEN_ENV)
            .env_remove(bot::mcp_memory::PROJECT_ENV)
            .env_remove(bot::mcp_memory::TIMEOUT_ENV)
            .env_remove(bot::craft::ARGV_ENV)
            .env_remove(bot::craft::CATALOG_ENV)
            .env_remove("SAENGHARNESS_CTX_EXE")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = child.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "child test failed: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let mark = stdout
            .lines()
            .find_map(|line| line.strip_prefix(CODE_MARK))
            .unwrap_or_else(|| panic!("no code line in:\n{stdout}"));
        Ran {
            code: mark.parse().ok(),
            stdout,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    /// [`run_tool`] for a `ctx` command: its index db in `dir`, one session, a 2 KB intent size.
    fn ctx_tool(dir: &Path, argv: &[&str], extra: &[(&str, &str)]) -> Ran {
        let db = dir.join("ctx.db");
        let mut env = vec![
            ("SAENGHARNESS_CTX_DB", text(&db)),
            ("SAENGHARNESS_CTX_SESSION", "thread-1"),
            ("SAENGHARNESS_CTX_INTENT_BYTES", "2000"),
        ];
        env.extend_from_slice(extra);
        run_tool(argv, "", &env)
    }

    /// One JSON-RPC request per line, as MCP clients send them.
    fn rpc(requests: &[serde_json::Value]) -> String {
        requests.iter().map(|r| format!("{r}\n")).collect()
    }

    /// The JSON replies in a child's stdout (its other lines are libtest noise).
    fn replies(stdout: &str) -> Vec<serde_json::Value> {
        stdout
            .lines()
            // The first reply shares a line with libtest's `test <name> ... ` prefix.
            .filter_map(|line| serde_json::from_str(&line[line.find('{')?..]).ok())
            .collect()
    }

    #[test]
    fn only_ctx_hook_and_mcp_are_tools() {
        for argv in [
            vec!["saengharness", "diag", "log"],
            vec!["saengharness", "config", "migrate"],
            vec!["saengharness", "harness", "--help"],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            assert_eq!(tool(cli.command.as_ref()), None);
        }
        assert_eq!(tool(None), None);
    }

    #[test]
    fn ctx_run_passes_the_exit_code_and_its_log_never_holds_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        // The token is only a redaction source; the command line below is logged as a preview.
        let command = format!("echo out-{TOKEN}; exit 3");
        let ran = ctx_tool(
            dir.path(),
            &["ctx", "run", "--", &command],
            &[
                (common::log::LOGS_DIR_ENV, text(&logs)),
                (bot::mcp_memory::TOKEN_ENV, TOKEN),
            ],
        );
        assert_eq!(ran.code, Some(3), "{}", ran.stdout);
        assert!(ran.stdout.contains("out-"), "{}", ran.stdout);
        let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap();
        assert!(log.contains("ctx: run start"), "{log}");
        assert!(!log.contains(TOKEN), "token leaked into the log: {log}");
        assert!(log.contains("[redacted:env]"), "{log}");
    }

    #[test]
    fn ctx_file_and_search_share_one_index_and_a_missing_file_exits_1() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.txt");
        let sections: Vec<String> = (0..300)
            .map(|i| format!("# Section {i}\nfiller text {i}"))
            .collect();
        let body = format!(
            "{}\n\n# Target\nmagic_marker_value\n",
            sections.join("\n\n")
        );
        std::fs::write(&big, body).unwrap();
        let ran = ctx_tool(
            dir.path(),
            &["ctx", "file", text(&big), "--intent", "magic_marker_value"],
            &[],
        );
        assert_eq!(ran.code, Some(0), "{}", ran.stdout);
        assert!(ran.stdout.contains("magic_marker_value"), "{}", ran.stdout);
        assert!(!ran.stdout.contains("filler text 7\n"), "{}", ran.stdout);

        // A second process: the index lives in the db file, not in memory.
        let ran = ctx_tool(
            dir.path(),
            &["ctx", "search", "magic_marker_value", "--source", "1"],
            &[],
        );
        assert_eq!(ran.code, Some(0), "{}", ran.stdout);
        assert!(ran.stdout.contains("magic_marker_value"), "{}", ran.stdout);

        let gone = dir.path().join("gone.txt");
        let ran = ctx_tool(
            dir.path(),
            &["ctx", "file", text(&gone), "--intent", "x"],
            &[],
        );
        assert_eq!(ran.code, Some(1), "{}", ran.stdout);
        assert!(ran.stdout.contains("[ctx] file: "), "{}", ran.stdout);
    }

    #[test]
    fn hook_ctx_rewrites_a_noisy_bash_call_and_swallows_garbage() {
        let payload = r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#;
        let ran = run_tool(&["hook", "ctx"], payload, &[]);
        assert_eq!(ran.code, Some(0));
        assert!(
            ran.stdout.contains("\"updatedInput\"") && ran.stdout.contains(" ctx run "),
            "{}",
            ran.stdout
        );
        let ran = run_tool(&["hook", "ctx"], "not json", &[]);
        assert_eq!(ran.code, Some(0));
        assert!(!ran.stdout.contains("updatedInput"), "{}", ran.stdout);
    }

    #[test]
    fn hook_compact_prints_the_file_and_logs_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("compact_context.txt");
        std::fs::write(&file, "remember: ภาษาไทย ok").unwrap();
        let ran = run_tool(&["hook", "compact", text(&file)], "", &[]);
        assert_eq!(ran.code, Some(0));
        assert!(
            ran.stdout.contains("remember: ภาษาไทย ok"),
            "{}",
            ran.stdout
        );

        let logs = dir.path().join("logs");
        let gone = dir.path().join("gone.txt");
        let ran = run_tool(
            &["hook", "compact", text(&gone)],
            "",
            &[(common::log::LOGS_DIR_ENV, text(&logs))],
        );
        assert_eq!(ran.code, Some(0), "a hook fails open");
        let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap();
        assert!(
            log.contains("[WARNING] hook: compact file unreadable"),
            "{log}"
        );
    }

    #[test]
    fn hook_rule_denies_through_the_context_file_and_read_gate_fails_open() {
        let dir = tempfile::tempdir().unwrap();
        let context = dir.path().join("rule_hook.json");
        std::fs::write(&context, r#"{"owner_prompt":"fix a bug","repo":""}"#).unwrap();
        let payload = r#"{"tool_name":"Bash","tool_input":{"command":"git reset --hard HEAD~1"}}"#;
        let ran = run_tool(&["hook", "rule", text(&context)], payload, &[]);
        assert_eq!(ran.code, Some(0));
        assert!(
            ran.stdout.contains("\"permissionDecision\":\"deny\"") && ran.stdout.contains("R5"),
            "{}",
            ran.stdout
        );

        // No context file: the read gate allows (prints nothing) and the hook still exits 0.
        let gone = dir.path().join("gone.json");
        let ran = run_tool(
            &["hook", "read-gate", text(&gone)],
            r#"{"tool_name":"Read","tool_input":{"file_path":"x.rs"}}"#,
            &[(bot::mcp_memory::TOKEN_ENV, TOKEN)],
        );
        assert_eq!(ran.code, Some(0));
        assert!(!ran.stdout.contains("deny"), "{}", ran.stdout);
    }

    #[test]
    fn mcp_subagent_reports_a_missing_agy_as_a_tool_error() {
        let dir = tempfile::tempdir().unwrap();
        let input = rpc(&[
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"gemini_subagent","arguments":{"prompt":"hello"}}}),
        ]);
        let ran = run_tool(
            &["mcp", "subagent"],
            &input,
            &[
                ("AGY_COMMAND", "saengharness-no-such-agy-xyz"),
                (bot::mcp_subagent::SESSION_DIR_ENV, text(dir.path())),
            ],
        );
        assert_eq!(ran.code, Some(0), "{}", ran.stderr);
        let replies = replies(&ran.stdout);
        assert_eq!(replies.len(), 2, "{}", ran.stdout);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(replies[1]["result"]["isError"], true, "{}", replies[1]);
        let reply = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(reply.starts_with("Gemini error"), "{reply}");
    }

    #[test]
    fn mcp_memory_lists_its_tools_over_stdio() {
        let input = rpc(&[
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        ]);
        let ran = run_tool(&["mcp", "memory"], &input, &[]);
        assert_eq!(ran.code, Some(0), "{}", ran.stderr);
        let replies = replies(&ran.stdout);
        assert_eq!(replies.len(), 2, "{}", ran.stdout);
        assert_eq!(
            replies[0]["result"]["serverInfo"]["name"],
            bot::mcp_memory::SERVER_NAME
        );
        let names: Vec<&str> = replies[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"mem_search"), "{names:?}");
    }

    #[test]
    fn mcp_craft_needs_its_env_and_reports_a_server_that_will_not_start() {
        let ran = run_tool(&["mcp", "craft"], "", &[]);
        assert_eq!(ran.code, Some(2));
        assert!(ran.stderr.contains(bot::craft::ARGV_ENV), "{}", ran.stderr);

        let input = rpc(&[
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"craft_find","arguments":{"query":"outline"}}}),
        ]);
        let ran = run_tool(
            &["mcp", "craft"],
            &input,
            &[(
                bot::craft::ARGV_ENV,
                r#"["saengharness-no-such-craft-xyz"]"#,
            )],
        );
        assert_eq!(ran.code, Some(0), "{}", ran.stderr);
        let replies = replies(&ran.stdout);
        assert_eq!(replies.len(), 2, "{}", ran.stdout);
        assert_eq!(
            replies[0]["result"]["serverInfo"]["name"],
            bot::craft::SERVER
        );
        assert_eq!(replies[1]["result"]["isError"], true, "{}", replies[1]);
    }
}
