//! Message dispatch: command table, shorthand, fuzzy match, folder bind.

pub mod commands;
pub mod difflib;
mod skill_host;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker, UserMarker};

use self::commands::Commands;
use crate::dashboard::Dashboard;
use crate::jobs::{ERROR_REACTION, PENDING_REACTION};
use crate::kill_job::is_error_result;
use crate::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, Out, chunk_text};
use crate::peak::{self, PeakGate};
use crate::retired;
use crate::router::Turn;
use crate::state::Seen;
use crate::t;

/// The live backends in the owner's display order Anvil, Claude, Gemini (Anvil spec step 3, owner
/// 2026-11-05; the keys of [`crate::backend_taxonomy::BACKENDS`]); `agy` was `gemini` and
/// `anvil` was `harness` until steps 1-2; the old keys still match ([`match_shorthand`]). Gemini
/// (`agy`) runs over ACP since 2026-12-05 (`docs/agy.md`); Grok (`grok`, `grok agent stdio`) too
/// (`docs/grok-cli.md`); ChatGPT (`codex`, `codex app-server`, alias `!chatgpt`) too
/// (`docs/codex-cli.md`).
pub const BACKENDS: [&str; 5] = ["anvil", "claude", "agy", "grok", "codex"];

/// Without a main channel, a message must start with this to start a job.
pub const TRIGGER: &str = "/agy";

/// `!help`'s text; `{trigger_line}` is its only placeholder.
const HELP: &str = include_str!("../../../assets/help.md");
/// The English twin of [`HELP`] (same placeholders); [`help_text`] picks by the display language.
const HELP_EN: &str = include_str!("../../../assets/help.en.md");

/// The `!help` text; `main` = a main channel is set, so plain messages start jobs.
pub fn help_text(main: bool) -> String {
    let line = if main {
        t!(
            th: "พิมพ์ข้อความในช่องนี้ได้เลย (ไม่ต้องมี prefix)",
            en: "Type a message in this channel (no prefix needed)"
        )
        .to_owned()
    } else {
        t!(
            th: format!("พิมพ์ `{TRIGGER} <ข้อความ>`"),
            en: format!("Type `{TRIGGER} <message>`")
        )
    };
    let help = t!(th: HELP, en: HELP_EN);
    help.replace("\r\n", "\n").replace("{trigger_line}", &line)
}

/// The `!<word>` shorthands ahead of the backends in the fuzzy table;
/// `evaluate` is its own key because it scores 0.667 against `eval`.
pub const SHORTHANDS: [&str; 10] = [
    "help",
    "usage",
    "progress",
    "balance",
    "harnessnew",
    "clear",
    "ls",
    "eval",
    "evaluate",
    "model",
];

/// The lowest fuzzy score a shorthand accepts.
const THRESHOLD: f64 = 0.8;

/// How a chain command is recognized in the lowercased, trimmed message.
#[derive(Clone, Copy)]
enum Rule {
    /// `startswith`: `!backendx` is still `!backend`.
    Prefix,
    /// The first whitespace-separated word.
    Word,
    /// The whole message, or the command and a space.
    Args,
}

/// The `!command` chain in the order they are tried.
const COMMANDS: [(&str, Rule); 45] = [
    // Ahead of the shorthands: bare `!agy` / `!grok` / `!codex` stay the backend switch.
    ("!agy login", Rule::Args),
    ("!grok login", Rule::Args),
    ("!grok logout", Rule::Args),
    ("!codex login", Rule::Args),
    ("!codex logout", Rule::Args),
    ("!backend", Rule::Prefix),
    ("!model", Rule::Prefix),
    ("!account", Rule::Prefix),
    ("!login", Rule::Prefix),
    ("!learn", Rule::Prefix),
    ("!memory", Rule::Word),
    ("!research", Rule::Prefix),
    ("!progress", Rule::Prefix),
    ("!kill", Rule::Word),
    ("!skill", Rule::Word),
    ("!skills", Rule::Word),
    ("!terminal", Rule::Prefix),
    ("!ls", Rule::Args),
    ("!explorer", Rule::Args),
    ("!key", Rule::Word),
    ("!continue", Rule::Word),
    ("!clear", Rule::Word),
    ("!compact", Rule::Word),
    ("!work", Rule::Word),
    ("!kanban", Rule::Word),
    ("!usagedash", Rule::Word),
    ("!tokens", Rule::Args),
    ("!token", Rule::Args),
    ("!eval", Rule::Word),
    ("!evaluate", Rule::Word),
    ("!browser", Rule::Args),
    ("!ge", Rule::Word),
    ("!goal", Rule::Word),
    ("!emails", Rule::Word),
    ("!settings", Rule::Word),
    ("!kept", Rule::Word),
    ("!tool", Rule::Word),
    ("!wakeup", Rule::Word),
    ("!feedback", Rule::Word),
    ("!auto", Rule::Word),
    ("!output-schema", Rule::Args),
    // Sync-docs (docs/sync-docs.md) plus the owner's typo aliases.
    ("!sync-docs", Rule::Word),
    ("!sync-doc", Rule::Word),
    ("!syncdocs", Rule::Word),
    ("!syncdoc", Rule::Word),
];

/// Every chain command name, in chain order (the feature-usage never-used list).
pub fn command_names() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().map(|(name, _)| *name)
}

/// The chain command `stripped` (the trimmed message) is; `None` for anything else.
pub fn parse(stripped: &str) -> Option<&'static str> {
    let lower = stripped.to_lowercase();
    // silent-ok: empty message has no first word; empty str matches no command
    let word = lower.split_whitespace().next().unwrap_or_default();
    COMMANDS
        .iter()
        .find(|(name, rule)| match rule {
            Rule::Prefix => lower.starts_with(name),
            Rule::Word => word == *name,
            Rule::Args => lower == *name || lower.starts_with(&format!("{name} ")),
        })
        .map(|(name, _)| *name)
}

/// The fuzzy key of a `!word` message with no space in it.
pub fn shorthand(stripped: &str) -> Option<&'static str> {
    if stripped.contains(' ') {
        return None;
    }
    stripped.strip_prefix('!').and_then(match_shorthand)
}

/// The table key `candidate` names: an exact key, else the best fuzzy score from
/// [`difflib::ratio`] and [`char_overlap_ratio`] at or above the threshold, the earlier key
/// winning a tie.
pub fn match_shorthand(candidate: &str) -> Option<&'static str> {
    let candidate = candidate.trim().to_lowercase();
    if candidate.is_empty() {
        return None;
    }
    // The old backend keys stay in the table so `!harness` (and its typos) still switches to
    // `anvil` instead of fuzzy-matching `harnessnew` (0.82), and `!gemini` / `!gmeini` to `agy`.
    // `!chatgpt` is the codex backend's alias (its label), not an old key.
    let old = [
        (crate::harness::OLD_KEY, crate::backends::ANVIL),
        (crate::agy::OLD_KEY, crate::model_resolve::AGY),
        ("chatgpt", crate::model_resolve::CODEX),
    ];
    let table = || {
        SHORTHANDS
            .into_iter()
            .chain(BACKENDS)
            .chain(old.map(|(key, _)| key))
            .chain(retired::KEYS)
    };
    let renamed = |key: &'static str| {
        old.iter()
            .find(|(was, _)| *was == key)
            .map_or(key, |(_, now)| now)
    };
    if let Some(key) = table().find(|key| *key == candidate) {
        return Some(renamed(key));
    }
    let (mut best, mut best_ratio) = (None, 0.0);
    for key in table() {
        let ratio = difflib::ratio(&candidate, key).max(char_overlap_ratio(&candidate, key));
        if ratio > best_ratio {
            (best, best_ratio) = (Some(key), ratio);
        }
    }
    best.filter(|_| best_ratio >= THRESHOLD).map(renamed)
}

/// Shared chars, repeats counted, over both lengths; 0.0 when either is empty.
pub fn char_overlap_ratio(a: &str, b: &str) -> f64 {
    let (la, lb) = (a.chars().count(), b.chars().count());
    if la == 0 || lb == 0 {
        return 0.0;
    }
    let mut counts: HashMap<char, usize> = HashMap::new();
    for c in a.chars() {
        *counts.entry(c).or_default() += 1;
    }
    let mut shared = 0;
    for c in b.chars() {
        if let Some(n) = counts.get_mut(&c).filter(|n| **n > 0) {
            *n -= 1;
            shared += 1;
        }
    }
    2.0 * shared as f64 / (la + lb) as f64
}

/// The folder `caption` names when it is nothing but a path: `X:\`, `X:/` or `\\` first, one
/// line, trimmed, then stripped of `"`, `'` and backticks in that order.
pub fn bare_path(caption: &str) -> Option<&str> {
    let candidate = caption
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`');
    if candidate.contains(['\n', '\r']) {
        return None;
    }
    let mut chars = candidate.chars();
    let drive = matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(letter), Some(':'), Some('\\' | '/')) if letter.is_ascii_alphabetic()
    );
    (drive || candidate.starts_with(r"\\")).then_some(candidate)
}

/// The last part of `path`, trailing separators ignored; `path` itself when nothing is left
/// (a bound folder's thread title).
pub fn leaf(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

/// The turn a bare folder path becomes: read only the folder's root rule files, then wait for a
/// task. [`pending_repo_path`] reads it back.
pub fn repo_instruction_prompt(path: &str) -> String {
    // The one backend prompt that follows the UI language (owner 2026-10-31): a model answers in
    // the language of the thread's first message, whatever the rules say
    // (docs/i18n.md#prompts-to-backends).
    crate::t!(
        th: format!(
            "เข้าไปที่โฟลเดอร์ {path} แล้วรอคำสั่ง \
             อ่านเฉพาะ README.md, AGENTS.md, CLAUDE.md ที่ root ของโฟลเดอร์ (ถ้ามี) \
             และจำกฎของ repo ที่เขียนไว้ไว้ใช้ตลอด thread \
             ห้ามอ่านไฟล์อื่น (รวมถึง docs/ และไฟล์ที่ README ลิงก์ไป) \
             ห้ามแก้ไขหรือสร้างไฟล์ ห้ามรันคำสั่ง \
             และห้ามเริ่มลงมือทำงานใด ๆ จนกว่าจะได้รับคำสั่งถัดไป \
             เมื่อได้รับคำสั่งแล้วอ่านไฟล์ได้ตามปกติ"
        ),
        en: format!(
            "Go into repo {path} and wait for instructions. \
             Read only README.md, AGENTS.md and CLAUDE.md at the folder root (when present) \
             and keep the repo rules they state for the whole thread. \
             Read no other file (not docs/, not the files README links to). \
             Do not edit or create files, do not run commands, \
             and do not start any work until the next instruction arrives. \
             Once it arrives, read files as usual."
        )
    )
}

/// The folder a [`repo_instruction_prompt`] turn (either UI language) names;
/// `None` for any other prompt. Like the regex's
/// `.+?`: first line, at least one char, up to the
/// earliest suffix, then trimmed.
pub fn pending_repo_path(prompt: &str) -> Option<&str> {
    // silent-ok: first line of an empty prompt is an Option miss; empty str matches no suffix
    let line = prompt.trim().split('\n').next().unwrap_or_default();
    [
        ("Go into repo ", " and wait for instructions."),
        // lang-ok: matches the Thai arm of repo_instruction_prompt; never Discord text
        ("เข้าไปที่โฟลเดอร์ ", " แล้วรอคำสั่ง"),
    ]
    .into_iter()
    .find_map(|(head, tail)| {
        let rest = line.strip_prefix(head)?;
        let first = rest.chars().next()?.len_utf8();
        Some(&rest[..first + rest[first..].find(tail)?])
    })
    .map(str::trim)
    .filter(|path| !path.is_empty())
}

/// At most 120 chars of `text` for a log line's `preview` field (`docs/logging.md`).
pub fn log_preview(text: &str) -> String {
    common::text::clip_chars(text, 120).to_owned()
}

/// Names a new thread opened off `channel` from its title; boot wires
/// `thread_naming::format_thread_name` with `channel`'s stored backend (`!backend`).
pub type Namer = Box<dyn Fn(u64, &str) -> String + Send + Sync>;

/// One Discord message as the gateway saw it.
#[derive(Debug, Clone)]
pub struct Incoming {
    pub id: Id<MessageMarker>,
    pub channel: Id<ChannelMarker>,
    /// The channel's parent: `Some` when the message is in a thread.
    pub parent: Option<Id<ChannelMarker>>,
    pub author: Id<UserMarker>,
    /// The bot wrote it.
    pub own: bool,
    pub content: String,
    /// Attachments or forwarded messages came with it.
    pub material: bool,
    /// The thread title when the caption is empty: the first attachment's filename, else the
    /// first forwarded message's text or filename.
    pub title: Option<String>,
}

/// What [`Dispatcher::handle`] takes.
#[derive(Debug, Clone)]
pub enum Input {
    Message(Incoming),
    /// A card's turn: the owner's words already, so it skips every check.
    Turn(Turn),
}

/// A backend run to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Where the run lives: the thread just opened, else the message's channel.
    pub channel: Id<ChannelMarker>,
    /// The caption or the repo turn; the consumer appends the forwarded and attachment text.
    pub prompt: String,
    /// The message that asked; `None` for a card turn.
    pub message: Option<MessageRef>,
    /// This message opened `channel`.
    pub new_thread: bool,
    /// The folder a bare path bound.
    pub repo: Option<PathBuf>,
    /// One-turn backend override (the session-limit retry); `None` = the thread's own backend.
    /// Never binds the thread.
    pub backend: Option<&'static str>,
    /// What started the turn; the per-turn policy (long watchdog cap, full-suite approval, the
    /// feedback seam) reads it instead of matching the prompt text (ROADMAP §5.2).
    pub kind: TurnKind,
}

/// What started a [`Job`]. Stored with the pending marker (`pending_jobs.kind`) and the parked
/// update queue, so a recovered or replayed turn keeps its policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnKind {
    /// The owner's message (or a card the owner pressed that carries their words).
    #[default]
    Owner,
    /// A bot-typed turn with no special policy (`!auto`, `!continue`, chain, scheduler, cards).
    Bot,
    /// The goal loop's start or continuation turn (`GOAL_START_PROMPT` / `GOAL_LOOP_PROMPT`).
    GoalLoop,
    /// The LLM self-feedback ask (`llm_feedback::ASK_PROMPT`).
    FeedbackAsk,
    /// `!browser`'s sub-agent turn.
    Browser,
    /// The resume turn after an orchestrator policy violation (strike below the limit): its
    /// prompt is the English warning (`orchestrator::resume_prompt`). Keeps the strike count.
    PolicyResume,
}

impl TurnKind {
    /// The long total watchdog cap (owner 2026-10-29: `!browser` and the goal loop).
    pub fn long(self) -> bool {
        matches!(self, Self::GoalLoop | Self::Browser)
    }

    /// The full suite and builds are pre-approved (owner 2026-11-19: the goal loop only).
    pub fn allows_suite(self) -> bool {
        self == Self::GoalLoop
    }

    /// A turn about the harness, not the work: no experience row, no learning (ROADMAP §4: the
    /// identical ask would cluster and draft a "how to give feedback" skill).
    pub fn is_meta(self) -> bool {
        self == Self::FeedbackAsk
    }

    /// The `pending_jobs.kind` text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Bot => "bot",
            Self::GoalLoop => "goal_loop",
            Self::FeedbackAsk => "feedback_ask",
            Self::Browser => "browser",
            Self::PolicyResume => "policy_resume",
        }
    }

    /// [`Self::as_str`] back; unknown text (a newer build's kind) reads as `Owner`.
    pub fn parse(text: &str) -> Self {
        [
            Self::Bot,
            Self::GoalLoop,
            Self::FeedbackAsk,
            Self::Browser,
            Self::PolicyResume,
        ]
        .into_iter()
        .find(|k| k.as_str() == text)
        .unwrap_or_default() // silent-ok: unknown or 'owner' text is the default kind
    }
}

/// A typed owner thread message's prompt: an open gate takes it as its answer (`replies`), then
/// the thread's pending wakeup notes ride in front (owner 2026-11-09, gate B: rejected /
/// cancelled / expired wakeups get no turn of their own). The dispatcher and the held card's
/// `Send now` both use it.
pub async fn typed_prompt(
    out: &Out,
    replies: Option<&crate::gate_card::Replies>,
    wakeups: Option<Arc<crate::lounge::Lounge>>,
    channel: Id<ChannelMarker>,
    mut prompt: String,
) -> String {
    if let Some(replies) = replies {
        prompt = replies.answer(out, channel.get(), prompt).await;
    }
    if let Some(store) = wakeups {
        let (cid, text) = (channel.get() as i64, prompt.clone());
        match tokio::task::spawn_blocking(move || crate::wakeup::with_notes(&store, cid, text))
            .await
        {
            Ok(with) => prompt = with,
            Err(error) => tracing::error!(
                channel = cid,
                %error,
                outcome = "prompt sent without notes",
                "dispatch: wakeup notes task failed"
            ),
        }
    }
    prompt
}

/// A stored channel id (`i64` rows) as a Discord id; `None` for 0 or negative.
pub fn channel_id(id: i64) -> Option<Id<ChannelMarker>> {
    u64::try_from(id).ok().and_then(Id::new_checked)
}

impl Job {
    /// A bot-typed turn in `channel` (a card press, a loop step, a command's own turn): no
    /// message asked for it, the thread already exists, its own repo and backend apply
    /// (ROADMAP §5.2: the one constructor instead of a literal per caller).
    pub fn synthetic(
        channel: Id<ChannelMarker>,
        prompt: impl Into<String>,
        kind: TurnKind,
    ) -> Self {
        Self {
            channel,
            prompt: prompt.into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind,
        }
    }
}

/// Turns owner messages and card turns into replies and [`Job`]s.
pub struct Dispatcher {
    out: Out,
    main: Option<Id<ChannelMarker>>,
    owner: Option<Id<UserMarker>>,
    namer: Namer,
    jobs: UnboundedSender<Job>,
    seen: Seen,
    /// The commands' dependencies; `None` logs them as unhandled.
    commands: Option<Arc<Commands>>,
    /// The own channel's dashboard, repainted after `!backend` switches it.
    dashboard: Option<Arc<Dashboard>>,
    /// The DeepSeek peak gate; `None` = never asks.
    peak: Option<Arc<PeakGate>>,
    /// Owner replies in a parked thread answer its gate (`gate_card`); `None` = no gates.
    gate_replies: Option<crate::gate_card::Replies>,
    /// `!terminal` and its sessions' thread input; `None` = not wired.
    terminal: Option<Arc<crate::terminal::Terminal>>,
    /// `!ls` / `!explorer`; `None` = not wired.
    explorer: Option<Arc<crate::explorer::Explorer>>,
    /// `!key <provider>`; `None` = not wired.
    key_entry: Option<Arc<crate::key_entry::KeyEntry>>,
    /// Held message cards (`held_message`): a thread message while a turn runs is held behind a
    /// card; `None` = switch off, every message queues its own turn.
    held: Option<(Arc<crate::cards::Cards>, Arc<dyn commands::JobControl>)>,
    /// Re-runs a main-channel message a GE `Logged in` press released
    /// (docs/ge-web.md#thread-open-check); `None` = the card cannot resume (tests).
    reopen: Option<Reopen>,
}

/// Hands a held message back to the bot's dispatcher ([`Dispatcher::reopen`]).
pub type Reopen = Arc<
    dyn Fn(Incoming) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

impl Dispatcher {
    /// `main`: the channel whose plain messages start jobs; `None` = only [`TRIGGER`] or
    /// material does, in any channel. `owner`: the only author heard; `None` = everyone.
    pub fn new(
        out: Out,
        main: Option<Id<ChannelMarker>>,
        owner: Option<Id<UserMarker>>,
        namer: Namer,
        jobs: UnboundedSender<Job>,
    ) -> Self {
        Self {
            out,
            main,
            owner,
            namer,
            jobs,
            seen: Seen::default(),
            commands: None,
            dashboard: None,
            peak: None,
            gate_replies: None,
            terminal: None,
            explorer: None,
            key_entry: None,
            held: None,
            reopen: None,
        }
    }

    /// Lets the GE `Logged in` card re-run the message it held.
    pub fn with_reopen(mut self, reopen: Reopen) -> Self {
        self.reopen = Some(reopen);
        self
    }

    /// A main-channel message the GE login card held: dispatched again with the duplicate
    /// check, the peak gate and the GE check skipped (the owner answered them already).
    pub async fn reopen(&self, message: Incoming) {
        tracing::info!(
            op = "ge_web.open_check",
            channel = message.channel.get(),
            message_id = message.id.get(),
            "dispatch: held message reopened"
        );
        self.message_at(message, true).await;
    }

    /// Holds a thread message behind a held card while `jobs` runs a turn there
    /// (`[saengharness] hold_busy_messages`, docs/held-message.md).
    pub fn with_held(
        mut self,
        cards: Arc<crate::cards::Cards>,
        jobs: Arc<dyn commands::JobControl>,
    ) -> Self {
        self.held = Some((cards, jobs));
        self
    }

    pub fn with_terminal(mut self, terminal: Arc<crate::terminal::Terminal>) -> Self {
        self.terminal = Some(terminal);
        self
    }

    pub fn with_explorer(mut self, explorer: Arc<crate::explorer::Explorer>) -> Self {
        self.explorer = Some(explorer);
        self
    }

    pub fn with_key_entry(mut self, key_entry: Arc<crate::key_entry::KeyEntry>) -> Self {
        self.key_entry = Some(key_entry);
        self
    }

    /// Answers the commands (`commands` module) with these dependencies.
    pub fn with_commands(mut self, commands: Arc<Commands>) -> Self {
        self.commands = Some(commands);
        self
    }

    /// Repaints `dashboard` after `!backend` switches the main channel.
    pub fn with_dashboard(mut self, dashboard: Arc<Dashboard>) -> Self {
        self.dashboard = Some(dashboard);
        self
    }

    /// Asks for `!ok` before a DeepSeek harness message during peak hours (`peak` module).
    pub fn with_peak(mut self, peak: Arc<PeakGate>) -> Self {
        self.peak = Some(peak);
        self
    }

    /// Lets a thread message answer the thread's open gate before its job starts.
    pub fn with_gate_replies(mut self, replies: crate::gate_card::Replies) -> Self {
        self.gate_replies = Some(replies);
        self
    }

    /// Handles one input to its end: a reply, a [`Job`] on the queue, or nothing.
    pub async fn handle(&self, input: Input) {
        match input {
            Input::Message(message) => self.message(message).await,
            Input::Turn(turn) => {
                tracing::info!(
                    channel = turn.channel.get(),
                    len = turn.text.len(),
                    preview = %log_preview(&turn.text),
                    "dispatch: card turn"
                );
                self.start(Job::synthetic(turn.channel, turn.text, turn.kind))
            }
        }
    }

    async fn message(&self, message: Incoming) {
        self.message_at(message, false).await;
    }

    /// `resumed` = a GE login card released it ([`Self::reopen`]).
    async fn message_at(&self, message: Incoming, resumed: bool) {
        let channel_id = message.channel.get();
        if message.own {
            tracing::debug!(
                channel = channel_id,
                reason = "own",
                "dispatch: message ignored"
            );
            return;
        }
        if !self.hears(&message) {
            tracing::debug!(
                channel = channel_id,
                reason = "not the main channel or not the owner",
                "dispatch: message ignored"
            );
            return;
        }
        if !resumed && !self.seen.first(message.id) {
            tracing::info!(
                channel = channel_id,
                message_id = message.id.get(),
                reason = "duplicate",
                "dispatch: message ignored"
            );
            return;
        }
        // An open peak question takes the next message in its channel.
        if self
            .peak
            .as_ref()
            .is_some_and(|gate| gate.consume(channel_id, message.author.get(), &message.content))
        {
            return;
        }
        tracing::info!(
            channel = channel_id,
            message_id = message.id.get(),
            thread = message.parent.is_some(),
            material = message.material,
            len = message.content.len(),
            preview = %log_preview(&message.content),
            "dispatch: message accepted"
        );
        // Every owner message stops the follow-up chain and the continue mode
        // before any parsing.
        let continue_was_on = self
            .commands
            .as_ref()
            .is_some_and(|cmds| cmds.jobs.owner_spoke(message.channel.get()));
        if continue_was_on {
            tracing::info!(
                channel = channel_id,
                reason = "owner spoke",
                "dispatch: continue mode stopped"
            );
        }
        // A live terminal session takes its thread's messages as shell input (`terminal`).
        if let Some(terminal) = &self.terminal
            && terminal.handle(&message).await
        {
            return;
        }
        let stripped = message.content.trim();
        if let Some(command) = parse(stripped) {
            crate::feature_usage::hit(&format!("cmd:{command}"));
            if let ("!ls" | "!explorer", Some(explorer)) = (command, &self.explorer) {
                explorer.command(&message).await;
            } else if let ("!key", Some(key_entry)) = (command, &self.key_entry) {
                key_entry.command(&message).await;
            } else if command == "!research" {
                tracing::info!(channel = channel_id, outcome = "retired", "cmd: research");
                self.say(message.channel, retired::research()).await;
            } else {
                let ran = match self.commands.clone() {
                    Some(cmds) => {
                        self.run_command(&cmds, command, &message, continue_was_on)
                            .await
                    }
                    None => false,
                };
                if !ran {
                    tracing::info!(
                        channel = channel_id,
                        command,
                        "dispatch: command unsupported"
                    );
                }
            }
            return;
        }
        if let Some(key) = shorthand(stripped) {
            tracing::info!(channel = channel_id, key, "dispatch: shorthand");
            crate::feature_usage::hit(&format!("short:{key}"));
            let cmds = self.commands.clone();
            if let Some(cmds) = cmds
                && self.run_shorthand(&cmds, key, &message).await
            {
                return;
            }
            if key == "help" {
                tracing::info!(channel = channel_id, "cmd: help");
                for chunk in chunk_text(&help_text(self.main.is_some()), DISCORD_CHUNK_SIZE) {
                    self.say(message.channel, &chunk).await;
                }
            } else if let Some(reply) = retired::reply(key) {
                tracing::info!(
                    channel = channel_id,
                    key,
                    outcome = "retired",
                    "dispatch: retired backend key"
                );
                self.say(message.channel, &reply).await;
            } else {
                tracing::info!(channel = channel_id, key, "dispatch: shorthand unsupported");
            }
            return;
        }
        let trigger = message.content.starts_with(TRIGGER);
        if self.main.is_none() && !trigger && !message.material {
            tracing::info!(
                channel = channel_id,
                reason = "no trigger and no material without a main channel",
                "dispatch: message ignored"
            );
            return;
        }
        let caption = if trigger {
            message.content[TRIGGER.len()..].trim()
        } else {
            stripped
        };
        let (mut prompt, mut repo, mut title) = (caption.to_owned(), None, None);
        // Owner 2026-11-11 (gate C): a bare folder path binds a folder only in the main channel;
        // inside a thread the same text is an ordinary prompt (it ran everywhere before).
        let bound = if message.parent.is_none() {
            bare_path(caption)
        } else {
            None
        };
        // Owner 2026-11-11: the main channel opens threads from a folder path or a dropped file,
        // nothing else; plain chat there opens no thread and gets no reply.
        if message.parent.is_none()
            && self.main.is_some()
            && !trigger
            && !message.material
            && bound.is_none()
        {
            tracing::info!(
                channel = channel_id,
                reason = "plain text in the main channel (no folder path, no attachment)",
                "dispatch: message ignored"
            );
            return;
        }
        if let Some(path) = bound {
            if !is_dir(path).await {
                tracing::info!(
                    channel = channel_id,
                    path,
                    outcome = "refused",
                    reason = "not a folder",
                    "dispatch: folder bind"
                );
                let refusal = t!(
                    th: format!(
                        "❌ ไม่มีโฟลเดอร์นี้อยู่จริง: `{path}`\nส่ง path ใหม่มาบรรทัดเดียว หรือกด `💻 My Computer` บน dashboard เพื่อเลือกจากรายการ"
                    ),
                    en: format!(
                        "❌ This folder does not exist: `{path}`\nSend the path again on one line, or press `💻 My Computer` on the dashboard to pick from a list"
                    )
                );
                self.say(message.channel, &refusal).await;
                return;
            }
            tracing::info!(
                channel = channel_id,
                path,
                outcome = "ok",
                "dispatch: folder bind"
            );
            prompt = repo_instruction_prompt(path);
            repo = Some(PathBuf::from(path));
            title = Some(leaf(path));
        }
        let asked = MessageRef {
            channel: message.channel,
            message: message.id,
        };
        let (mut channel, mut new_thread) = (message.channel, false);
        if message.parent.is_none() {
            // The gate runs before the pre-open ping, on the backend
            // and model the new thread gets.
            if !resumed && !self.peak_allows(asked, message.author.get(), true).await {
                return;
            }
            if !resumed && !self.ge_before_open(asked, &message).await {
                return;
            }
            if !self.ping_before_open(asked).await {
                return;
            }
            let title = title
                .or_else(|| Some(caption).filter(|caption| !caption.is_empty()))
                .or(message.title.as_deref())
                .unwrap_or("agy session");
            let name = (self.namer)(message.channel.get(), title);
            match self.out.create_thread_from_message(asked, &name).await {
                Ok(thread) => {
                    tracing::info!(
                        channel = channel_id,
                        thread = thread.get(),
                        name = %name,
                        "dispatch: thread opened"
                    );
                    (channel, new_thread) = (thread, true)
                }
                Err(error) => tracing::warn!(
                    channel = channel_id,
                    %error,
                    reason = "create failed; the job stays in the channel",
                    "dispatch: thread not opened"
                ),
            }
        }
        // Owner 2026-11-20: a bare path message existed only to open the thread, so it goes once
        // the thread is up and the main channel stays clean. A message-started thread survives its
        // starter message (live S11.201: starter gone, thread alive, not archived).
        if bound.is_some() && new_thread {
            match self.out.delete(asked).await {
                Ok(()) => tracing::info!(
                    channel = channel_id,
                    thread = channel.get(),
                    message_id = message.id.get(),
                    "dispatch: path message deleted"
                ),
                Err(error) => tracing::warn!(
                    channel = channel_id,
                    message_id = message.id.get(),
                    %error,
                    next = "left in the channel; the job still runs",
                    "dispatch: path message not deleted"
                ),
            }
        }
        // The thread opens first, so an empty trigger still gets one.
        if prompt.is_empty() && !message.material {
            tracing::info!(
                channel = channel_id,
                trigger,
                reason = "empty prompt",
                "dispatch: message ignored"
            );
            if trigger {
                // The trigger prefix keeps its old text; it starts a job on the thread's backend.
                let hint = t!(
                    th: format!("พิมพ์ `{TRIGGER} <ข้อความ>` เพื่อเริ่มงานครับ"),
                    en: format!("Type `{TRIGGER} <message>` to start a job")
                );
                self.say(message.channel, &hint).await;
            }
            return;
        }
        // A thread message is gated before its job.
        if message.parent.is_some() && !self.peak_allows(asked, message.author.get(), false).await {
            return;
        }
        // Held message cards: a busy thread keeps the text behind a card, before the gate
        // answer and wakeup notes (both run when the card's text is sent).
        if message.parent.is_some() && self.hold(&prompt, asked).await {
            return;
        }
        if message.parent.is_some() {
            let wakeups = self.commands.as_ref().and_then(|c| c.jobs.wakeups());
            prompt = typed_prompt(
                &self.out,
                self.gate_replies.as_ref(),
                wakeups,
                channel,
                prompt,
            )
            .await;
        }
        self.start(Job {
            channel,
            prompt,
            message: Some(asked),
            new_thread,
            repo,
            backend: None,
            kind: TurnKind::Owner,
        });
    }

    /// Posts a held card for `prompt` when a turn runs in `asked.channel`; `true` = held (no
    /// job). A card post or store failure logs ERROR and returns `false`: the text goes out as
    /// a normal turn, never lost.
    async fn hold(&self, prompt: &str, asked: MessageRef) -> bool {
        let Some((cards, jobs)) = &self.held else {
            return false;
        };
        let channel = asked.channel;
        let Some(turn_job) = jobs.running(channel.get()).into_iter().next() else {
            return false;
        };
        let no = match crate::held_message::next_no(cards, channel) {
            Ok(no) => no,
            Err(error) => {
                tracing::error!(op = "held_message", channel = channel.get(), %error, next = "message sent as a normal turn", "held: store read failed");
                return false;
            }
        };
        let mut held = crate::held_message::Held::new(channel, no, prompt, Some(asked), &turn_job);
        let view = crate::held_message::View::TurnRunning;
        let card = match self
            .out
            .send(channel, &crate::held_message::message(&held, None, view))
            .await
        {
            Ok(card) => card,
            Err(error) => {
                tracing::error!(op = "held_message", id = %held.id, channel = channel.get(), %error, next = "message sent as a normal turn", "held: card send failed");
                return false;
            }
        };
        if let Err(error) = crate::held_message::insert(cards, card, &mut held) {
            tracing::error!(op = "held_message", id = %held.id, channel = channel.get(), %error, next = "message sent as a normal turn", "held: store write failed");
            let target = MessageRef {
                channel,
                message: card,
            };
            if let Err(error) = self.out.delete(target).await {
                tracing::warn!(op = "held_message", id = %held.id, %error, "held: orphan card not deleted");
            }
            return false;
        }
        tracing::info!(
            op = "held_message",
            id = %held.id,
            channel = channel.get(),
            no,
            turn_job = %turn_job,
            len = prompt.len(),
            "held: posted"
        );
        true
    }

    /// The main channel or a thread under it from
    /// the owner; an unset one lets everything through.
    fn hears(&self, message: &Incoming) -> bool {
        let place = self
            .main
            .is_none_or(|main| message.channel == main || message.parent == Some(main));
        place && self.owner.is_none_or(|owner| message.author == owner)
    }

    /// Pings the backend the new thread gets before opening it; a
    /// failed ping opens nothing (❌ + the reason in the channel). `true` = open the thread.
    /// Without the commands' dependencies there is nothing to ping.
    async fn ping_before_open(&self, asked: MessageRef) -> bool {
        let Some(commands) = &self.commands else {
            tracing::info!(
                channel = asked.channel.get(),
                outcome = "skipped",
                reason = "no commands wired",
                "dispatch: pre-open ping"
            );
            return true;
        };
        self.react(asked, PENDING_REACTION, true).await;
        let (jobs, channel) = (commands.jobs.clone(), asked.channel.get());
        let backend = jobs.backend(channel);
        let started = std::time::Instant::now();
        let result = {
            let (jobs, backend) = (jobs.clone(), backend.clone());
            tokio::task::spawn_blocking(move || jobs.ping_new_thread(&backend, channel))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(channel, %error, "dispatch: pre-open ping task failed");
                    format!("❌ ping crashed: {error}")
                })
        };
        let ms = started.elapsed().as_millis() as u64;
        if !is_error_result(&result) {
            tracing::info!(channel, backend = %backend, ms, outcome = "ok", "dispatch: pre-open ping");
            return true;
        }
        tracing::warn!(
            channel,
            backend = %backend,
            ms,
            outcome = "error",
            len = result.len(),
            preview = %log_preview(&result),
            reason = "ping failed; no thread opened",
            "dispatch: pre-open ping"
        );
        let name = jobs.display_name(&backend);
        let refusal = t!(
            th: format!("❌ ไม่ได้สร้าง thread ใหม่ เพราะเชื่อมต่อ `{name}` ไม่สำเร็จ:\n{result}"),
            en: format!("❌ No new thread was created: connecting to `{name}` failed:\n{result}")
        );
        self.say(asked.channel, &refusal).await;
        self.react(asked, PENDING_REACTION, false).await;
        self.react(asked, ERROR_REACTION, true).await;
        false
    }

    /// The GE readiness check when the new thread runs on the ge_web provider (design
    /// ge-login-assist D3): `true` = go on with the ping. Signed out = the `Logged in` card holds
    /// `message` (⏳ stays); any other state = the reason, ❌, no thread.
    async fn ge_before_open(&self, asked: MessageRef, message: &Incoming) -> bool {
        use crate::ge_web::login_card::{self, Gate, Resume};
        let Some(commands) = &self.commands else {
            return true;
        };
        let channel = asked.channel.get();
        let backend = commands.jobs.backend(channel);
        if !commands.jobs.new_thread_on_ge_web(&backend, channel) {
            return true;
        }
        self.react(asked, PENDING_REACTION, true).await;
        let resume: Resume = match &self.reopen {
            Some(reopen) => {
                let (reopen, message) = (reopen.clone(), message.clone());
                Box::new(move || reopen(message))
            }
            None => {
                tracing::warn!(
                    op = "ge_web.open_check",
                    channel,
                    reason = "no reopen wired",
                    "dispatch: login card cannot resume"
                );
                Box::new(|| Box::pin(async {}))
            }
        };
        match login_card::gate(&self.out, asked.channel, resume).await {
            Gate::Go => true,
            Gate::Held => false,
            Gate::Refused(text) => {
                tracing::warn!(
                    op = "ge_web.open_check",
                    channel,
                    backend = %backend,
                    outcome = "refused",
                    preview = %log_preview(&text),
                    "dispatch: no thread opened"
                );
                self.say(asked.channel, &text).await;
                self.react(asked, PENDING_REACTION, false).await;
                self.react(asked, ERROR_REACTION, true).await;
                false
            }
        }
    }

    /// The peak gate for `asked`: `true` = go on. The provider is the one the harness profile
    /// of a new thread off `asked.channel` (`new_thread`) or of the thread itself runs
    /// (`Models::backend_profile`, the resolver the turn reads). Asks, waits for the asker's
    /// reply and, on anything but `!ok` or silence, says the cancel text.
    async fn peak_allows(&self, asked: MessageRef, author: u64, new_thread: bool) -> bool {
        let (Some(gate), Some(cmds)) = (&self.peak, &self.commands) else {
            return true;
        };
        let channel = asked.channel.get();
        let backend = cmds.jobs.backend(channel);
        let resolved = match cmds
            .models
            .backend_profile(&backend, (!new_thread).then_some(channel))
        {
            Some(Ok(resolved)) => Some(resolved),
            Some(Err(error)) => {
                tracing::warn!(channel, backend = %backend, %error, "peak: no profile, not asked");
                None
            }
            None => None, // silent-ok: not a harness backend, nothing to gate
        };
        let Some(resolved) = resolved.filter(|r| gate.required(Some(&r.provider))) else {
            return true;
        };
        let provider = &resolved.provider;
        tracing::info!(
            channel,
            backend = %backend,
            provider = %provider.name,
            model = %resolved.profile.model,
            "peak: asked"
        );
        let now = gate.now();
        let reply = gate.arm(channel, author);
        self.say(
            asked.channel,
            &peak::ask_text(provider, now, gate.timeout()),
        )
        .await;
        if gate.answer(channel, reply).await {
            return true;
        }
        self.say(asked.channel, &peak::cancel_text(provider, now))
            .await;
        false
    }

    /// Sets or clears a reaction; a failure is only logged.
    async fn react(&self, asked: MessageRef, emoji: &str, on: bool) {
        if let Err(error) = self.out.react(asked, emoji, on).await {
            tracing::warn!(
                channel = asked.channel.get(),
                emoji,
                on,
                %error,
                "dispatch: reaction not set"
            );
        }
    }

    async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        self.say_ref(channel, text).await;
    }

    /// [`Self::say`] returning the posted message; `None` = not sent (logged).
    async fn say_ref(&self, channel: Id<ChannelMarker>, text: &str) -> Option<MessageRef> {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        match self.out.send(channel, &message).await {
            Ok(id) => Some(MessageRef {
                channel,
                message: id,
            }),
            Err(error) => {
                tracing::warn!(channel = channel.get(), %error, "dispatch: reply not sent");
                None
            }
        }
    }

    /// Replaces `placeholder`'s text with `text`; no placeholder, or the edit fails = a new
    /// message.
    async fn say_or_edit(
        &self,
        channel: Id<ChannelMarker>,
        placeholder: Option<MessageRef>,
        text: &str,
    ) {
        if let Some(target) = placeholder {
            let edit = crate::out::Edit {
                content: Some(text.to_owned()),
                ..crate::out::Edit::default()
            };
            match self.out.edit(target, &edit).await {
                Ok(()) => return,
                Err(error) => tracing::warn!(
                    channel = channel.get(),
                    %error,
                    reason = "posting a new reply",
                    "dispatch: placeholder not edited"
                ),
            }
        }
        self.say(channel, text).await;
    }

    fn start(&self, job: Job) {
        let (channel, new_thread, len) = (job.channel.get(), job.new_thread, job.prompt.len());
        let repo = job.repo.is_some();
        if self.jobs.send(job).is_err() {
            tracing::warn!(
                channel,
                reason = "job queue closed",
                outcome = "dropped",
                "dispatch: job not queued"
            );
            return;
        }
        tracing::info!(channel, new_thread, len, repo, "dispatch: job queued");
    }
}

/// `path` is a folder, checked off the async threads.
async fn is_dir(path: &str) -> bool {
    let path = PathBuf::from(path);
    tokio::task::spawn_blocking(move || path.is_dir())
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "dispatch: folder check task failed");
            false
        })
}
