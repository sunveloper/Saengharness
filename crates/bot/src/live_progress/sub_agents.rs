//! One ⏳ card per harness sub-agent (`agent` / `send_message` tool). The child writes its
//! events to `<session dir>/agents/<name>/events.jsonl` (`--events-file`); the parent closes the
//! file with `{"type":"agent_exit","code":..,"killed":..}`. Each tick scans the folder: a file
//! touched this turn with no exit line gets a card fed by the harness parser; its exit line
//! deletes the card and posts one line (done or the error). The claude backend's own Agent tool
//! feeds the same cards from its stdout ([`ClaudeTasks`]). See docs/progress.md#sub-agent-cards.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use twilight_model::channel::message::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{
    Activity, CardMeter, LiveProgress, Parser, TAIL_BYTES, activity, parse_claude, progress_embed,
};
use crate::jobs::summary::Summary;
use crate::out::{DeleteButton, Edit, Message, MessageRef};

/// Sub-folder of the harness session dir holding one folder per agent (harness `AGENTS_DIR`).
pub const AGENTS_DIR: &str = "agents";
/// The child's events file inside its folder (harness `EVENTS_FILE`).
pub const EVENTS_FILE: &str = "events.jsonl";
/// The child's metadata next to it (harness `META_FILE`): `profile` (blank = the parent's) and
/// `model`.
pub const META_FILE: &str = "agent.json";
/// How long [`SubCards::finish`] waits for the last pass.
const FINISH_WAIT: Duration = Duration::from_secs(10);

/// How one run of a sub-agent ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed(String),
}

/// The outcome in an events file tail: `None` while it has no `agent_exit` line (running).
/// Exit 0 = done; killed or non-zero = failed with the last `error` event's message.
pub fn outcome(tail: &str) -> Option<Outcome> {
    let mut error = None;
    let mut exit = None;
    for event in tail
        .lines()
        // silent-ok: a tail cut mid-line or a partial last line is not an event yet
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        match event.get("type").and_then(Value::as_str) {
            Some("start") => (error, exit) = (None, None),
            Some("error") => {
                error = event
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            Some("agent_exit") => {
                let killed = event.get("killed").and_then(Value::as_bool) == Some(true);
                exit = Some((killed, event.get("code").and_then(Value::as_i64)));
            }
            _ => {}
        }
    }
    let (killed, code) = exit?;
    Some(match (killed, code) {
        (true, _) => Outcome::Failed(crate::t!(th: "ถูกหยุด", en: "stopped").to_owned()),
        (false, Some(0)) => Outcome::Done,
        (false, code) => Outcome::Failed(error.unwrap_or_else(|| match code {
            Some(code) => format!("exit code {code}"),
            None => "exit code ?".to_owned(),
        })),
    })
}

/// The one line a finished sub-agent leaves: `None` for a done run unless `done_notice`
/// (`SUB_AGENT_DONE_NOTICE`); a failed or stopped run always posts, its error in a code block cut
/// to `error_max` chars (`SUB_AGENT_ERROR_MAX_CHARS`).
pub fn finished_line(
    name: &str,
    outcome: &Outcome,
    done_notice: bool,
    error_max: usize,
) -> Option<String> {
    match outcome {
        Outcome::Done => done_notice.then(|| {
            crate::t!(
                th: format!("✅ sub agent `{name}` เสร็จแล้ว"),
                en: format!("✅ sub agent `{name}` finished")
            )
        }),
        Outcome::Failed(error) => {
            let mut cut: String = error.chars().take(error_max).collect();
            if cut.len() < error.len() {
                cut.push('…');
            }
            // A fence inside the error would close the block early: a zero-width space breaks it.
            let cut = cut.replace("```", "`\u{200B}``");
            Some(format!("❌ sub agent `{name}`:\n```text\n{cut}\n```"))
        }
    }
}

/// What a file looked like when its run was closed: a later change is a new run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub modified: SystemTime,
    pub len: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Running,
    Done(Seen),
}

/// One events file this tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    pub name: String,
    pub path: PathBuf,
    /// The run's own stream lines when it shares a file with other runs (claude); `None` = the
    /// whole file at `path` is this run's (harness).
    pub tail: Option<String>,
    pub seen: Seen,
    pub outcome: Option<Outcome>,
    /// Claude: the run's model (its Agent call's `model`, then its own `message.model`); `None` =
    /// not known yet (the parent's). Harness: always `None` (its `agent.json` names the profile).
    pub model: Option<String>,
    /// Claude: the `effort` its Agent call asked for; `None` = none asked.
    pub effort: Option<String>,
}

/// What a sub agent's ⏳ card heads with (owner 2026-11-24): the model line and account of the
/// profile it runs (`summary`; the job id and elapsed are set per tick) and the meter pricing its
/// live tokens. `Default` = the bare head (job id + elapsed only).
#[derive(Clone, Default)]
pub struct Head {
    pub summary: Summary,
    pub meter: Option<CardMeter>,
}

/// The head of a harness run on its own profile (its `agent.json` `profile`, at its `agent.json`
/// `effort` when present, else the profile's own); `None` = unknown.
pub type ProfileHead = dyn Fn(&str, Option<&str>) -> Option<Head> + Send + Sync;

/// A job's sub-agent heads: the parent job's own (a run on the parent's profile and model, and a
/// claude run until its own model shows) and the resolver of a harness run on its own `profile`
/// (blocking: the meter's Go probe). The resolver's `None` = the parent's backend with the run's
/// model id.
#[derive(Clone)]
pub struct Heads {
    pub parent: Head,
    pub profile: Arc<ProfileHead>,
}

impl Default for Heads {
    fn default() -> Self {
        Self {
            parent: Head::default(),
            profile: Arc::new(|_, _| None),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A run started: post its card.
    Open(String),
    /// A run ended: delete its card (if any) and post the line.
    Close(String, Outcome),
}

/// The tick's actions. A file last touched before `since` is a previous turn's; a run that both
/// started and ended between two ticks gets only its line.
pub fn plan(tracked: &HashMap<String, Track>, scans: &[Scan], since: SystemTime) -> Vec<Action> {
    let mut actions = Vec::new();
    for scan in scans {
        let fresh = match tracked.get(&scan.name) {
            None => scan.seen.modified >= since,
            Some(Track::Running) => {
                if let Some(o) = &scan.outcome {
                    actions.push(Action::Close(scan.name.clone(), o.clone()));
                }
                continue;
            }
            Some(Track::Done(seen)) => *seen != scan.seen,
        };
        if !fresh {
            continue;
        }
        actions.push(match &scan.outcome {
            None => Action::Open(scan.name.clone()),
            Some(o) => Action::Close(scan.name.clone(), o.clone()),
        });
    }
    actions
}

/// Every `<agents dir>/<name>/events.jsonl`, name order; a missing dir is no agent yet.
pub fn scan(agents_dir: &Path) -> Vec<Scan> {
    let Ok(entries) = std::fs::read_dir(agents_dir) else {
        return Vec::new(); // silent-ok: no agents folder = this turn started no sub-agent
    };
    let mut scans: Vec<Scan> = entries
        // silent-ok: an entry gone mid-scan is an agent folder removed, nothing to show
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path().join(EVENTS_FILE);
            let meta = std::fs::metadata(&path).ok()?; // silent-ok: a folder with no events file is an older agent
            let seen = Seen {
                modified: meta.modified().ok()?, // silent-ok: no mtime = cannot tell the run, skip it
                len: meta.len(),
            };
            Some(Scan {
                name: entry.file_name().to_string_lossy().into_owned(),
                outcome: outcome(&super::read_stdout_tail(&path, TAIL_BYTES)),
                path,
                tail: None,
                seen,
                model: None,
                effort: None,
            })
        })
        .collect();
    scans.sort_by(|a, b| a.name.cmp(&b.name));
    scans
}

/// The card of `scan`'s running run, headed by `head` (its profile's, see [`Heads`]).
pub fn card_embed(job: &str, scan: &Scan, elapsed: Duration, head: &Head) -> Embed {
    let name = &scan.name;
    let found = match &scan.tail {
        Some(tail) => parse_claude(tail),
        None => activity(Some(Parser::Harness), Some(&scan.path)),
    };
    // A harness run's role is in its `agent.json` `agent`; a claude run has none (its name).
    let (role, ordinal) = scan
        .tail
        .is_none()
        .then(|| role_of(&scan.path))
        .flatten()
        .unzip();
    child_embed(
        job,
        &agent_label(name, role.as_deref(), ordinal.flatten()),
        found,
        elapsed,
        head,
    )
}

fn child_embed(
    job: &str,
    label: &str,
    found: Option<Activity>,
    elapsed: Duration,
    head: &Head,
) -> Embed {
    let mut found = found;
    // A child is never the orchestrator: no mode mark, its own label instead.
    let summary = Summary {
        job_id: job.to_owned(),
        mode: Default::default(),
        ..head.summary.clone()
    };
    let summary =
        super::state::metered(&summary, &mut found, elapsed.as_secs(), head.meter.as_ref());
    let mut embed = progress_embed(&summary, found.as_ref(), None, &[]);
    if let Some(field) = embed.fields.first_mut() {
        field.value = with_label(&field.value, label);
    }
    embed
}

/// `value`'s first line (`🤖 Anvil ▸ model ..`, `jobs::summary::head_lines`) with `label` after
/// the backend, where an orchestrator turn shows `🎼 Orchestrator`.
fn with_label(value: &str, label: &str) -> String {
    let (first, rest) = value.split_once('\n').unwrap_or((value, ""));
    let first = match first.split_once(" ▸ ") {
        Some((backend, tail)) => format!("{backend} ▸ {label} ▸ {tail}"),
        None => format!("{first} ▸ {label}"),
    };
    if rest.is_empty() {
        first
    } else {
        format!("{first}\n{rest}")
    }
}

/// `agent.json` `agent` and `ordinal` next to a harness run's events file.
fn role_of(events: &Path) -> Option<(String, Option<u32>)> {
    let bytes = std::fs::read(events.with_file_name(META_FILE)).ok()?; // silent-ok: unreadable meta is logged by `harness_head`; no role = the plain name
    let meta: Value = serde_json::from_slice(&bytes).ok()?; // silent-ok: bad json = no role
    let role = meta.get("agent")?.as_str()?.to_owned();
    let ordinal = meta
        .get("ordinal")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    Some((role, ordinal))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// The roles of `agent.json` `agent` (crates/harness role agents); `base3` and `browser` are plain
/// agents, not roles.
const ROLES: [&str; 4] = ["scout", "coder", "reviewer", "writer"];

/// The one label of a sub agent's card (`Coder-2`): the capitalized role + its spawn `ordinal`
/// (`agent.json` `ordinal`, the Nth child of that role, whatever the folder name). No ordinal
/// (older agent) = the number after the folder name's last `-` when numeric, else the bare role.
/// No role = the capitalized folder name (also a Claude CLI run, which has no role).
pub fn agent_label(name: &str, role: Option<&str>, ordinal: Option<u32>) -> String {
    let Some(role) = role.filter(|r| ROLES.contains(r)) else {
        return capitalize(name);
    };
    if let Some(n) = ordinal {
        return format!("{}-{n}", capitalize(role));
    }
    match name.rsplit_once('-') {
        Some((_, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{}-{n}", capitalize(role))
        }
        _ => capitalize(role),
    }
}

/// Where a job's sub-agent runs show up.
#[derive(Debug, Clone)]
pub enum Source {
    /// Harness: the session's `agents/` dir, one events file per agent.
    Harness(PathBuf),
    /// Claude CLI: the job's stream-json stdout (Agent-tool `task_*` events).
    Claude(PathBuf),
}

enum Feed {
    Harness(PathBuf),
    Claude(ClaudeTasks),
}

impl Feed {
    fn scan(&mut self) -> Vec<Scan> {
        match self {
            Feed::Harness(dir) => scan(dir),
            Feed::Claude(tasks) => tasks.read(),
        }
    }
}

/// One Agent-tool run in a claude stream.
struct Task {
    id: String,
    tool_use: String,
    name: String,
    lines: Vec<String>,
    bytes: usize,
    seen: Seen,
    outcome: Option<Outcome>,
    model: Option<String>,
    effort: Option<String>,
}

/// Follows a claude job's stream-json stdout for Agent-tool sub agents (CLI 2.1.306,
/// `tests/fixtures/claude/stream_sub_agents.jsonl`): `system/task_started` with a `task_type`
/// ending in `agent` opens a run named by its `description`; `assistant`/`user` lines whose
/// `parent_tool_use_id` is the run's `tool_use_id` are its activity; `system/task_notification`
/// closes it (`completed` = done, else failed with its `summary`, else its status). A run's model
/// is its Agent call's `model` (an alias) until its own assistant line names the real id
/// (`message.model`, CLI 2.1.306); its effort is the call's `effort` when asked.
pub struct ClaudeTasks {
    path: PathBuf,
    offset: u64,
    incomplete: Vec<u8>,
    tasks: Vec<Task>,
    /// Agent calls seen before their `task_started`: tool_use id -> (model, effort) asked.
    asked: HashMap<String, (Option<String>, Option<String>)>,
}

impl ClaudeTasks {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            incomplete: Vec::new(),
            tasks: Vec::new(),
            asked: HashMap::new(),
        }
    }

    /// Reads the lines written since the last call; every run so far, start order.
    pub fn read(&mut self) -> Vec<Scan> {
        use std::io::{Read, Seek, SeekFrom};
        let mut data = Vec::new();
        // silent-ok: no stdout yet (or gone) = nothing new this tick
        if let Ok(mut file) = std::fs::File::open(&self.path)
            && file.seek(SeekFrom::Start(self.offset)).is_ok()
            && let Ok(n) = file.read_to_end(&mut data)
        {
            self.offset += n as u64;
        }
        self.incomplete.extend_from_slice(&data);
        if let Some(end) = self.incomplete.iter().rposition(|b| *b == b'\n') {
            let complete: Vec<u8> = self.incomplete.drain(..=end).collect();
            for line in String::from_utf8_lossy(&complete).lines() {
                self.feed(line.trim());
            }
        }
        self.tasks
            .iter()
            .map(|t| Scan {
                name: t.name.clone(),
                path: self.path.clone(),
                tail: Some(t.lines.concat()),
                seen: t.seen,
                outcome: t.outcome.clone(),
                model: t.model.clone(),
                effort: t.effort.clone(),
            })
            .collect()
    }

    /// Records the `model` / `effort` of every Agent (`Task` before CLI 2.1.63) call in a
    /// top-level assistant line.
    fn note_calls(&mut self, event: &serde_json::Map<String, Value>) {
        let blocks = event
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array);
        for block in blocks.into_iter().flatten() {
            let name = block.get("name").and_then(Value::as_str);
            let (Some("Agent" | "Task"), Some(id)) =
                (name, block.get("id").and_then(Value::as_str))
            else {
                continue;
            };
            let input = |k: &str| {
                block
                    .get("input")
                    .and_then(|i| i.get(k))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty() && *v != "inherit")
                    .map(str::to_owned)
            };
            self.asked
                .insert(id.to_owned(), (input("model"), input("effort")));
        }
    }

    fn feed(&mut self, line: &str) {
        // silent-ok: a non-JSON stdout line (CLI warning) is no event
        let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let field = |k: &str| event.get(k).and_then(Value::as_str);
        match (field("type"), field("subtype")) {
            (Some("system"), Some("task_started")) => {
                if !field("task_type").is_none_or(|k| k.ends_with("agent")) {
                    return; // a background shell, not a sub agent
                }
                let (Some(id), Some(tool_use)) = (field("task_id"), field("tool_use_id")) else {
                    return;
                };
                let base = field("description")
                    .filter(|d| !d.trim().is_empty())
                    .unwrap_or(id)
                    .to_owned();
                let taken = self
                    .tasks
                    .iter()
                    .filter(|t| t.name == base || t.name.starts_with(&format!("{base} #")))
                    .count();
                let name = match taken {
                    0 => base,
                    n => format!("{base} #{}", n + 1),
                };
                // silent-ok: a call not seen (tail started mid-run) asked for nothing we know
                let (model, effort) = self.asked.remove(tool_use).unwrap_or_default();
                self.tasks.push(Task {
                    id: id.to_owned(),
                    tool_use: tool_use.to_owned(),
                    name,
                    lines: Vec::new(),
                    bytes: 0,
                    seen: Seen {
                        modified: SystemTime::now(),
                        len: 0,
                    },
                    outcome: None,
                    model,
                    effort,
                });
            }
            (Some("system"), Some("task_notification")) => {
                let id = field("task_id");
                let Some(task) = self.tasks.iter_mut().find(|t| Some(t.id.as_str()) == id) else {
                    return;
                };
                let status = field("status").unwrap_or("?");
                task.outcome = Some(if status == "completed" {
                    Outcome::Done
                } else {
                    let summary = field("summary").map(str::trim).filter(|s| !s.is_empty());
                    Outcome::Failed(summary.unwrap_or(status).to_owned())
                });
            }
            (Some(kind @ ("assistant" | "user")), _) => {
                let parent = field("parent_tool_use_id");
                if parent.is_none() && kind == "assistant" {
                    self.note_calls(&event);
                }
                let Some(task) = self
                    .tasks
                    .iter_mut()
                    .find(|t| Some(t.tool_use.as_str()) == parent)
                else {
                    return;
                };
                let ran = event
                    .get("message")
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty());
                if let Some(model) = ran {
                    task.model = Some(model.to_owned());
                }
                task.bytes += line.len() + 1;
                task.lines.push(format!("{line}\n"));
                // ponytail: drops whole lines from the front past the tail cap; enough for a card.
                while task.bytes > TAIL_BYTES as usize && task.lines.len() > 1 {
                    task.bytes -= task.lines.remove(0).len();
                }
            }
            _ => {}
        }
    }
}

struct Running {
    card: Option<MessageRef>,
    started: Instant,
    head: Head,
}

/// A claude run's head: the parent job's, with the run's model once known. The effort is the
/// call's own when asked, else the parent's only while the run is on the parent's model (the CLI
/// runs a sub agent on another model at that model's default, docs code.claude.com sub-agents
/// "Choose an effort level"), else none: never a level the run does not have.
pub fn claude_head(parent: &Head, scan: &Scan) -> Head {
    fn api_id(m: &str) -> &str {
        crate::claude::profile::model_spec(m).map_or(m, |s| s.api_id)
    }
    let mut head = parent.clone();
    if let Some(model) = scan.model.as_deref() {
        let same = parent
            .summary
            .model
            .as_deref()
            .is_some_and(|p| api_id(p) == api_id(model));
        head.summary.model = Some(model.to_owned());
        if !same {
            head.summary.effort = None;
        }
    }
    if let Some(effort) = &scan.effort {
        head.summary.effort = Some(effort.clone());
    }
    head
}

/// A harness run's head: the profile its `agent.json` names, resolved off the reactor; a blank
/// profile = the parent's head. An unreadable meta or a profile the resolver lacks keeps the
/// parent's backend with the run's own model id, no effort and no meter (never the parent's model).
async fn harness_head(job: &str, name: &str, heads: &Heads, events: &Path) -> Head {
    let path = events.with_file_name(META_FILE);
    // silent-ok: an unreadable or bad meta is logged once below as the fallback
    let meta = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(meta) = meta else {
        tracing::warn!(
            job,
            agent = name,
            path = %path.display(),
            fallback = "the parent's head",
            "progress: sub-agent meta unreadable"
        );
        return heads.parent.clone();
    };
    let text = |k: &str| {
        meta.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let Some(profile) = text("profile") else {
        return heads.parent.clone();
    };
    let effort = text("effort");
    let resolve = heads.profile.clone();
    let (asked, level) = (profile.clone(), effort.clone());
    let resolved = tokio::task::spawn_blocking(move || resolve(&asked, level.as_deref()))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(job, agent = name, %error, "progress: sub-agent head task failed");
            None
        });
    tracing::info!(
        job,
        agent = name,
        profile,
        effort = effort.as_deref().unwrap_or(""),
        resolved = resolved.is_some(),
        "progress: sub-agent head"
    );
    resolved.unwrap_or_else(|| {
        let mut head = heads.parent.clone();
        head.summary.model = text("model");
        head.summary.effort = None;
        head.meter = None;
        head
    })
}

/// The per-job loop; [`SubCards::finish`] runs its last pass.
pub struct SubCards {
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl SubCards {
    /// Starts watching `source` for runs touched at or after `since`; each card heads with its
    /// run's profile from `heads`.
    pub fn spawn(
        live: Arc<LiveProgress>,
        job: String,
        channel: Id<ChannelMarker>,
        source: Source,
        since: SystemTime,
        heads: Heads,
    ) -> Self {
        let (stop, rx) = watch::channel(false);
        let feed = match source {
            Source::Harness(dir) => Feed::Harness(dir),
            Source::Claude(path) => Feed::Claude(ClaudeTasks::new(path)),
        };
        let watch = Watch {
            live,
            job,
            channel,
            heads,
        };
        let handle = tokio::spawn(run(watch, feed, since, rx));
        SubCards { stop, handle }
    }

    /// Job end: one last pass, then every card still open closes as stopped with the turn.
    pub async fn finish(self) {
        let _ = self.stop.send(true); // silent-ok: a loop already gone has nothing left to close
        if tokio::time::timeout(FINISH_WAIT, self.handle)
            .await
            .is_err()
        {
            tracing::warn!("progress: sub-agent cards not closed in time");
        }
    }
}

/// What one job's sub-agent loop posts to and heads its cards with.
struct Watch {
    live: Arc<LiveProgress>,
    job: String,
    channel: Id<ChannelMarker>,
    heads: Heads,
}

async fn run(w: Watch, mut feed: Feed, since: SystemTime, mut stop: watch::Receiver<bool>) {
    let Watch {
        live,
        job,
        channel,
        heads,
    } = w;
    let mut tracked: HashMap<String, Track> = HashMap::new();
    let mut running: HashMap<String, Running> = HashMap::new();
    loop {
        let stopping = tokio::select! {
            () = tokio::time::sleep(live.tick()) => *stop.borrow(),
            changed = stop.changed() => changed.is_err() || *stop.borrow(),
        };
        let scans = feed.scan();
        for action in plan(&tracked, &scans, since) {
            match action {
                Action::Open(name) => {
                    let Some(found) = scans.iter().find(|s| s.name == name) else {
                        continue;
                    };
                    let head = match feed {
                        Feed::Harness(_) => harness_head(&job, &name, &heads, &found.path).await,
                        Feed::Claude(_) => claude_head(&heads.parent, found),
                    };
                    let card = open(
                        &live,
                        &job,
                        channel,
                        &name,
                        card_embed(&job, found, Duration::ZERO, &head),
                    )
                    .await;
                    tracked.insert(name.clone(), Track::Running);
                    running.insert(
                        name,
                        Running {
                            card,
                            started: Instant::now(),
                            head,
                        },
                    );
                }
                Action::Close(name, outcome) => {
                    if let Some(found) = scans.iter().find(|s| s.name == name) {
                        tracked.insert(name.clone(), Track::Done(found.seen));
                    }
                    let card = running.remove(&name).and_then(|r| r.card);
                    close(&live, &job, channel, &name, card, &outcome).await;
                }
            }
        }
        if stopping {
            let stopped = Outcome::Failed(
                crate::t!(th: "หยุดพร้อม turn หลัก", en: "stopped with the main turn").to_owned(),
            );
            for (name, r) in running.drain() {
                close(&live, &job, channel, &name, r.card, &stopped).await;
            }
            return;
        }
        for (name, r) in &running {
            if let Some(card) = r.card
                && let Some(found) = scans.iter().find(|s| &s.name == name)
            {
                // A claude run's model shows on its first assistant line, after the card opened.
                let head = match feed {
                    Feed::Harness(_) => r.head.clone(),
                    Feed::Claude(_) => claude_head(&heads.parent, found),
                };
                let edit = Edit {
                    content: Some(String::new()),
                    embeds: Some(vec![card_embed(&job, found, r.started.elapsed(), &head)]),
                    ..Edit::default()
                };
                live.queue().queue_edit(card, edit);
            }
        }
    }
}

fn key(job: &str, name: &str) -> String {
    format!("{job}/{name}")
}

/// Posts `name`'s card when the thread shows progress; `None` = no card (off or send failed).
async fn open(
    live: &Arc<LiveProgress>,
    job: &str,
    channel: Id<ChannelMarker>,
    name: &str,
    embed: Embed,
) -> Option<MessageRef> {
    tracing::info!(job, agent = name, "progress: sub-agent started");
    if !live.enabled(channel) {
        return None;
    }
    let message = Message {
        embeds: vec![embed],
        delete_button: DeleteButton::Never,
        ..Message::default()
    };
    match live.queue().out().send(channel, &message).await {
        Ok(message) => {
            let card = MessageRef { channel, message };
            live.register_card(&key(job, name), card);
            Some(card)
        }
        Err(error) => {
            tracing::warn!(job, agent = name, %error, "progress: sub-agent card not sent");
            None
        }
    }
}

async fn close(
    live: &Arc<LiveProgress>,
    job: &str,
    channel: Id<ChannelMarker>,
    name: &str,
    card: Option<MessageRef>,
    outcome: &Outcome,
) {
    tracing::info!(job, agent = name, outcome = ?outcome, "progress: sub-agent finished");
    if let Some(card) = card {
        live.forget(&key(job, name));
        if let Err(error) = live.queue().out().delete(card).await {
            tracing::warn!(job, agent = name, %error, "progress: sub-agent card not deleted");
        }
    }
    let settings = live.settings();
    let Some(content) = finished_line(
        name,
        outcome,
        settings.sub_agent_done_notice,
        settings.sub_agent_error_max,
    ) else {
        return;
    };
    let line = Message {
        content,
        ..Message::default()
    };
    if let Err(error) = live.queue().out().send(channel, &line).await {
        tracing::warn!(job, agent = name, %error, "progress: sub-agent line not sent");
    }
}
