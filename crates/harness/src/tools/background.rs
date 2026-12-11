//! Background shell tasks: `run_terminal_command` with `process_type: BACKGROUND` starts one here
//! and returns a task id at once; `task_output` reads (optionally waits for) its output and
//! status, or kills its tree with `stop: true`. Tasks live for the harness process = one turn; `cli`
//! calls [`Registry::stop_all`] before exit. Rules: docs/harness.md#background-tasks.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use common::llm::ToolDef;
use common::process::kill_process_tree;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::terminal::{
    BoundedOutputBuffer, DRAIN_GRACE, MAX_TERMINAL_TIMEOUT_SECONDS, drain_with, error_message, obj,
    output_buffer, spawn_shell,
};
use super::{Tool, ToolCtx, ToolError, expected, invalid, log};
use crate::log::Level;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Status {
    Running,
    Exited(Option<i32>),
    Killed,
}

/// A background task that is a child harness (`agent` / `send_message`): its report carries the
/// child's final answer, read from its session file.
pub struct AgentTask {
    pub name: String,
    pub session_file: PathBuf,
    /// Gets the closing `{"type":"agent_exit","code":..,"killed":..}` line.
    pub events_file: PathBuf,
    /// The orchestrator's session dir: its Notebook records this child's start and exit
    /// ([`super::notebook::on_start`], [`super::notebook::on_exit`]). `None` = not an
    /// orchestrator's child (base3 keeps no notebook).
    pub notebook: Option<PathBuf>,
    /// The brief this run was sent (M6): its end is attested once ([`crate::brief::child_end`])
    /// and every report from the task carries the block as `attestation`.
    pub brief: Option<crate::brief::BriefRecord>,
}

struct Task {
    command: String,
    agent: Option<AgentTask>,
    /// The attestation block of a briefed agent's run, set once at its exit.
    attestation: OnceLock<String>,
    /// The orchestrator copy of [`Task::attestation`] (shown with a result digest), set with it.
    attestation_short: OnceLock<String>,
    /// The evidence id issued to a finished command task (child sessions), set once.
    evidence: OnceLock<String>,
    /// Unix ms the task started: an agent result older than this is a previous turn's.
    started_ms: i64,
    /// Unix ms the task finished; 0 while running.
    ended_ms: AtomicI64,
    pid: Option<u32>,
    stdout: Arc<Mutex<BoundedOutputBuffer>>,
    stderr: Arc<Mutex<BoundedOutputBuffer>>,
    killed: AtomicBool,
    status: watch::Receiver<Status>,
}

/// `tool_calls=N edits=M` of a running child, counted from its events file (`tool_call` lines;
/// an edit = a `write_file`/`str_replace` result without `errorMessage`). An unreadable file
/// counts 0 and logs a warning.
fn progress_line(events_file: &Path) -> String {
    let text = match std::fs::read_to_string(events_file) {
        Ok(t) => t,
        Err(e) => {
            log(
                Level::Warn,
                "background task: events file unreadable",
                json!({"op": "task_progress", "path": events_file.display().to_string(), "error": e.to_string()}),
            );
            String::new()
        }
    };
    let (mut calls, mut edits) = (0, 0);
    for line in text.lines() {
        // silent-ok: a partial last line while the child writes
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("tool_call") => calls += 1,
            Some("tool_result")
                if matches!(v["toolName"].as_str(), Some("write_file" | "str_replace")) =>
            {
                let ok = v["output"]
                    .as_str()
                    .and_then(|o| serde_json::from_str::<Value>(o).ok())
                    .is_some_and(|o| o.is_object() && o.get("errorMessage").is_none());
                edits += usize::from(ok);
            }
            _ => {}
        }
    }
    format!("tool_calls={calls} edits={edits}")
}

/// Closes an agent's events file with its exit, before the task reports (a foreground caller
/// returns only after it).
fn append_exit(path: &Path, status: Status) {
    let (code, killed) = match status {
        Status::Exited(code) => (code, false),
        Status::Killed => (None, true),
        Status::Running => return,
    };
    let line = json!({"type": "agent_exit", "code": code, "killed": killed});
    let written = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = written {
        log(
            Level::Warn,
            "background task: agent exit line not written",
            json!({"path": path.display().to_string(), "error": e.to_string()}),
        );
    }
}

impl Task {
    fn status(&self) -> Status {
        *self.status.borrow()
    }

    /// Seconds from the start to now (running) or to the exit (finished), one decimal.
    fn elapsed_s(&self) -> f64 {
        let end = self
            .ended_ms
            .load(Ordering::SeqCst)
            .max(self.started_ms)
            .max(if self.status() == Status::Running {
                chrono::Utc::now().timestamp_millis()
            } else {
                0
            });
        ((end - self.started_ms) as f64 / 100.0).round() / 10.0
    }

    /// Mark killed, then kill the tree (blocks up to 5 s). `false` = already finished.
    fn kill(&self) -> bool {
        if self.status() != Status::Running {
            return false;
        }
        self.killed.store(true, Ordering::SeqCst);
        if let Some(pid) = self.pid {
            kill_process_tree(pid);
        }
        true
    }
    async fn wait(&self, wait: Duration) {
        let mut rx = self.status.clone();
        // A timeout (tokio caps a huge one at its far future) or a closed channel both mean
        // "report the status as it is now".
        let _ = tokio::time::timeout(wait, rx.wait_for(|s| *s != Status::Running)).await; // silent-ok: timeout = report the status as it is now
    }

    fn report(&self, id: &str, message: Option<&str>) -> String {
        let status = self.status();
        if let Some(agent) = &self.agent {
            return self.agent_report(id, agent, status, message);
        }
        let mut pairs = vec![
            ("taskId", Value::from(id)),
            (
                "command",
                Value::from(super::terminal::echoed_command(&self.command)),
            ),
            (
                "status",
                Value::from(match status {
                    Status::Running => "running",
                    Status::Exited(_) => "exited",
                    Status::Killed => "killed",
                }),
            ),
            // Seconds since the start (feedback theme 4, L#8): running = how long so far, so slow
            // and hung are distinguishable; finished = the run's length (frozen at the exit).
            ("elapsed_s", Value::from(self.elapsed_s())),
        ];
        if let Status::Exited(Some(code)) = status {
            pairs.push(("exitCode", Value::from(code)));
        }
        pairs.push(("stdout", Value::String(lock(&self.stdout).format())));
        let stderr = lock(&self.stderr).format();
        if !stderr.is_empty() {
            pairs.push(("stderr", Value::String(stderr)));
        }
        if let Some(m) = message {
            pairs.push(("message", Value::from(m)));
        }
        obj(&pairs)
    }

    /// Running: the child's streamed text so far. Finished: its `result` (or `error`) from the
    /// session file, only when that file was saved by this run.
    fn agent_report(
        &self,
        id: &str,
        agent: &AgentTask,
        status: Status,
        message: Option<&str>,
    ) -> String {
        let mut pairs = vec![
            ("taskId", Value::from(id)),
            ("agent", Value::from(agent.name.as_str())),
        ];
        match status {
            Status::Running => {
                pairs.push(("status", Value::from("running")));
                pairs.push(("progress", Value::String(progress_line(&agent.events_file))));
                pairs.push(("stdout", Value::String(lock(&self.stdout).format())));
            }
            Status::Killed => {
                pairs.push(("status", Value::from("killed")));
                pairs.push(("stdout", Value::String(lock(&self.stdout).format())));
            }
            Status::Exited(code) => match crate::session::load(&agent.session_file) {
                Ok(Some(state)) if state.ended_at.unwrap_or(0) >= self.started_ms => {
                    match state.output {
                        crate::session::Output::Text { text } => {
                            pairs.push(("status", Value::from("completed")));
                            let digest = digest_result(agent, &text, self.attestation.get());
                            let short = digest.is_some();
                            pairs.push(("result", Value::String(digest.unwrap_or(text))));
                            if let Some(block) = self.attestation.get() {
                                let block = match self.attestation_short.get() {
                                    Some(s) if short => s.clone(),
                                    _ => block.clone(),
                                };
                                pairs.push(("attestation", Value::String(block)));
                            }
                        }
                        crate::session::Output::Error { message, .. } => {
                            pairs.push(("status", Value::from("error")));
                            pairs.push(("error", Value::String(message)));
                        }
                        // The child's turn was stopped by a guard (M6): its caller gets the
                        // violation's fields (ROADMAP §Kill-switch).
                        crate::session::Output::PolicyViolation { message } => {
                            pairs.push(("status", Value::from("policy_violation")));
                            pairs.push(("error", Value::String(message)));
                            let last = agent
                                .session_file
                                .parent()
                                .and_then(crate::policy_guard::last_violation);
                            for key in [
                                "paths",
                                "classes",
                                "layer",
                                "restored",
                                "quarantined",
                                "strike",
                            ] {
                                if let Some(v) = last.as_ref().and_then(|l| l.get(key)) {
                                    pairs.push((key, v.clone()));
                                }
                            }
                            // Design role-guidebook D4/D5: the routed `Blocked:` lines, for a
                            // foreground and a background child alike (both read this report).
                            let blocked = agent.brief.as_ref().zip(agent.session_file.parent());
                            if let Some(lines) = blocked.and_then(|(record, dir)| {
                                crate::brief::violation_blocked(
                                    dir,
                                    &record.role,
                                    agent.notebook.as_deref(),
                                )
                            }) {
                                pairs.push(("blocked", Value::String(lines)));
                            }
                        }
                    }
                }
                other => {
                    let why = match other {
                        Err(e) => e,
                        _ => "the child saved no result for this run".to_string(),
                    };
                    pairs.push(("status", Value::from("error")));
                    pairs.push((
                        "error",
                        Value::String(format!("{why} (exit code {code:?})")),
                    ));
                    pairs.push(("stderr", Value::String(lock(&self.stderr).format())));
                }
            },
        }
        if let Some(m) = message {
            pairs.push(("message", Value::from(m)));
        }
        obj(&pairs)
    }
}

/// The digest of a role child's result for an orchestrator parent (design
/// orchestrator-result-digest D1), the full text stored on disk; `None` = the full text goes
/// out (not an orchestrator's role child, no report line, switch off, or the file failed).
fn digest_result(agent: &AgentTask, text: &str, attestation: Option<&String>) -> Option<String> {
    let record = agent.brief.as_ref()?;
    agent.notebook.as_ref()?;
    if !crate::brief::digest_on() {
        return None;
    }
    let dir = agent.session_file.parent()?;
    let digest =
        crate::brief::result_digest(text, record, &agent.name, attestation.map(String::as_str))?;
    match crate::brief::store_result(dir, record.seq, text) {
        Ok(file) => {
            log(
                Level::Info,
                "orchestrator: result digest",
                json!({"op": "orchestrator.result_digest", "agent": agent.name,
                       "report": format!("R{}", record.seq.max(1)), "raw": text.chars().count(),
                       "sent": digest.chars().count(), "file": file.display().to_string()}),
            );
            Some(digest)
        }
        Err(e) => {
            log(
                Level::Warn,
                "orchestrator: result digest skipped",
                json!({"op": "orchestrator.result_digest", "agent": agent.name, "error": e,
                       "next": "the full text is returned"}),
            );
            None
        }
    }
}

/// An agent task exited: its run's output (when this run saved one) is attested against its
/// brief, or its violation recorded in the orchestrator's Notebook ([`crate::brief::child_end`]).
fn child_finished(task: &Task) -> Option<(String, String)> {
    let agent = task.agent.as_ref()?;
    let state = match crate::session::load(&agent.session_file) {
        Ok(Some(state)) if state.ended_at.unwrap_or(0) >= task.started_ms => state, // silent-ok: no end time = an older run's file
        _ => return None, // silent-ok: no fresh result; agent_report says why
    };
    let child_dir = agent.session_file.parent()?;
    match &agent.brief {
        Some(record) => crate::brief::child_end_both(
            record,
            &agent.name,
            child_dir,
            agent.notebook.as_deref(),
            &state.output,
        ),
        None => {
            if let (Some(nb), crate::session::Output::PolicyViolation { .. }) =
                (&agent.notebook, &state.output)
            {
                crate::brief::note_violation(child_dir, nb, &agent.name);
            }
            None
        }
    }
}

fn lock(buf: &Mutex<BoundedOutputBuffer>) -> std::sync::MutexGuard<'_, BoundedOutputBuffer> {
    buf.lock().unwrap_or_else(|p| p.into_inner())
}

/// Short per-process token (base36 of the start second, 4 chars) in every task id: ids of
/// different turns (processes) never collide.
fn process_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut n = chrono::Utc::now().timestamp().unsigned_abs() % 36u64.pow(4);
        let mut s = [b'0'; 4];
        for c in s.iter_mut().rev() {
            *c = b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize];
            n /= 36;
        }
        String::from_utf8_lossy(&s).into_owned()
    })
}

/// Background tasks of one harness process.
#[derive(Default)]
pub struct Registry {
    tasks: Mutex<HashMap<String, Arc<Task>>>,
    next: AtomicU64,
}

/// The process-wide registry the tools use.
pub fn global() -> &'static Registry {
    static GLOBAL: OnceLock<Registry> = OnceLock::new();
    GLOBAL.get_or_init(Registry::default)
}

impl Registry {
    fn get(&self, id: &str) -> Option<Arc<Task>> {
        self.tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }
    /// Spawn `bash -c command` in `cwd` (`stdin` written then closed when given); returns the
    /// task id. Needs a tokio runtime.
    pub fn start(
        &self,
        command: &str,
        cwd: PathBuf,
        stdin: Option<&str>,
    ) -> Result<String, String> {
        let scratch = super::terminal::scratch_dir(&cwd);
        self.start_in(command, cwd, stdin, &scratch)
    }

    /// [`Registry::start`] with the shell's `SAENGHARNESS_SCRATCH` dir given.
    pub fn start_in(
        &self,
        command: &str,
        cwd: PathBuf,
        stdin: Option<&str>,
        scratch: &Path,
    ) -> Result<String, String> {
        let child = spawn_shell(command, cwd, stdin, scratch)?;
        Ok(self.adopt(command, child, None))
    }

    /// `(name, task id)` of every running agent task, ordered by id.
    pub fn running_agents(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(_, t)| t.status() == Status::Running)
            .filter_map(|(id, t)| t.agent.as_ref().map(|a| (a.name.clone(), id.clone())))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    /// The running task of agent `name`, if any.
    pub fn running_agent(&self, name: &str) -> Option<String> {
        self.tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(_, t)| {
                t.status() == Status::Running && t.agent.as_ref().is_some_and(|a| a.name == name)
            })
            .map(|(id, _)| id.clone())
    }

    /// Track a spawned `child` (piped stdout/stderr) as a task; returns its id. Needs a tokio
    /// runtime.
    pub fn adopt(
        &self,
        command: &str,
        mut child: tokio::process::Child,
        agent: Option<AgentTask>,
    ) -> String {
        let id = format!(
            "bg-{}-{}",
            process_token(),
            self.next.fetch_add(1, Ordering::SeqCst) + 1
        );
        let (tx, rx) = watch::channel(Status::Running);
        let task = Arc::new(Task {
            command: command.to_string(),
            agent,
            attestation: OnceLock::new(),
            attestation_short: OnceLock::new(),
            evidence: OnceLock::new(),
            started_ms: chrono::Utc::now().timestamp_millis(),
            ended_ms: AtomicI64::new(0),
            pid: child.id(),
            stdout: Arc::new(Mutex::new(output_buffer("stdout"))),
            stderr: Arc::new(Mutex::new(output_buffer("stderr"))),
            killed: AtomicBool::new(false),
            status: rx,
        });
        let pipes = [
            (
                child
                    .stdout
                    .take()
                    .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
                task.stdout.clone(),
            ),
            (
                child
                    .stderr
                    .take()
                    .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
                task.stderr.clone(),
            ),
        ];
        let drains: Vec<_> = pipes
            .into_iter()
            .map(|(pipe, buf)| tokio::spawn(drain_with(pipe, move |s| lock(&buf).append(s))))
            .collect();
        let waiter = task.clone();
        let task_id = id.clone();
        tokio::spawn(async move {
            let code = match child.wait().await {
                Ok(status) => status.code(),
                Err(e) => {
                    log(
                        Level::Warn,
                        "background task: wait failed",
                        json!({"task": task_id, "error": e.to_string()}),
                    );
                    None
                }
            };
            // A grandchild may hold the pipes open forever: give in-flight output DRAIN_GRACE.
            // silent-ok: past the grace the output read so far is what the task reports
            let _ = tokio::time::timeout(DRAIN_GRACE, futures_util::future::join_all(drains)).await;
            let status = if waiter.killed.load(Ordering::SeqCst) {
                Status::Killed
            } else {
                Status::Exited(code)
            };
            waiter
                .ended_ms
                .store(chrono::Utc::now().timestamp_millis(), Ordering::SeqCst);
            log(
                Level::Info,
                "background task: finished",
                json!({"task": task_id, "status": format!("{status:?}"), "elapsed_s": waiter.elapsed_s()}),
            );
            if let Some(agent) = &waiter.agent {
                append_exit(&agent.events_file, status);
                if let Some(dir) = &agent.notebook {
                    super::notebook::on_exit(dir, &agent.name, status == Status::Killed);
                }
                if matches!(status, Status::Exited(_)) {
                    let task = waiter.clone();
                    // git diff + notebook writes: off the async worker.
                    let block = tokio::task::spawn_blocking(move || child_finished(&task))
                        .await
                        .unwrap_or_else(|e| {
                            log(
                                Level::Error,
                                "background task: attestation panicked",
                                json!({"task": task_id, "error": e.to_string(), "next": "reported without attestation"}),
                            );
                            None
                        });
                    if let Some((block, short)) = block {
                        let _ = waiter.attestation_short.set(short); // silent-ok: set once per task, here only
                        let _ = waiter.attestation.set(block); // silent-ok: set once per task, here only
                    }
                }
            }
            let _ = tx.send(status); // silent-ok: no receiver left means nobody reads this task
        });
        log(
            Level::Info,
            "background task: started",
            json!({"task": id, "pid": task.pid}),
        );
        if let Some(agent) = &task.agent
            && let Some(dir) = &agent.notebook
        {
            super::notebook::on_start(dir, &agent.name);
        }
        self.tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.clone(), task);
        id
    }

    /// Status and output of `id` after waiting up to `wait` for it to finish; `None` = unknown id.
    pub async fn output(&self, id: &str, wait: Duration) -> Option<String> {
        let task = self.get(id)?;
        task.wait(wait).await;
        Some(task.report(id, None))
    }

    /// Kill `id`'s tree and report it; `None` = unknown id.
    pub async fn stop(&self, id: &str) -> Option<String> {
        let task = self.get(id)?;
        let killer = task.clone();
        let killed = tokio::task::spawn_blocking(move || killer.kill())
            .await
            .unwrap_or(false); // silent-ok: a panicked kill thread reports "already finished"
        if !killed {
            return Some(task.report(id, Some("Task already finished")));
        }
        log(Level::Info, "background task: stopped", json!({"task": id}));
        task.wait(Duration::from_secs(5)).await;
        Some(task.report(id, None))
    }

    /// `report` of a finished command task of a child session with its `evidenceId` added: issued
    /// once per task, a repeat call returns the same id. Anything else is returned unchanged.
    fn with_evidence(&self, id: &str, report: String, ctx: &ToolCtx) -> String {
        let Some(task) = self.get(id) else {
            return report;
        };
        let Status::Exited(Some(code)) = task.status() else {
            return report;
        };
        if task.agent.is_some() || !super::terminal::is_child_session(&ctx.session_dir) {
            return report;
        }
        let evidence = task.evidence.get_or_init(|| {
            let e = crate::brief::issue_evidence(
                &ctx.session_dir,
                &task.command,
                &ctx.cwd.to_string_lossy(),
                Some(code),
                u64::try_from((task.elapsed_s() * 1000.0) as i64).unwrap_or(0),
                &lock(&task.stdout).format(),
            );
            log(
                Level::Info,
                "background task: evidence issued",
                json!({"op": "task_evidence", "task": id, "evidence": e.id, "exit": code}),
            );
            e.id
        });
        super::terminal::append_evidence_id(&report, false, evidence)
    }

    /// Kill every running task (end of turn); returns how many were running.
    pub fn stop_all(&self) -> usize {
        let tasks: Vec<Arc<Task>> = self
            .tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        let n = tasks.iter().filter(|t| t.kill()).count();
        if n > 0 {
            log(
                Level::Info,
                "background task: stopped at turn end",
                json!({"count": n}),
            );
        }
        n
    }
}

/// `task_id` (required), `wait_seconds` (0..=600, default 0), `stop` (default false).
fn parse(input: &Value) -> Result<(String, Duration, bool), ToolError> {
    let mut issues = Vec::new();
    // `taskId` (the terminal reply's own key) reads as `task_id` (owner 2026-10-30).
    let id = match input.get("task_id").or_else(|| input.get("taskId")) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        other => {
            issues.push(("task_id".to_string(), expected("string", other)));
            None
        }
    };
    let wait = match input.get("wait_seconds") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n
            .as_f64()
            .unwrap_or(0.0) // silent-ok: serde numbers always convert to f64
            .clamp(0.0, MAX_TERMINAL_TIMEOUT_SECONDS),
        other => {
            issues.push(("wait_seconds".to_string(), expected("number", other)));
            0.0
        }
    };
    let stop = match input.get("stop") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        other => {
            issues.push(("stop".to_string(), expected("boolean", other)));
            false
        }
    };
    match id {
        Some(id) if issues.is_empty() => Ok((id, Duration::from_secs_f64(wait), stop)),
        _ => Err(invalid(TASK_OUTPUT, &issues, None)),
    }
}

fn unknown(id: &str) -> String {
    error_message(format!("No background task \"{id}\""))
}

pub const TASK_OUTPUT: &str = "task_output";

/// Status + output of a background task (`run_terminal_command` BACKGROUND or `agent`
/// run_in_background); `stop: true` kills its tree first (Claude Code TaskOutput + TaskStop).
pub struct TaskOutput;

impl Tool for TaskOutput {
    fn aliases(&self) -> &'static [&'static str] {
        &["taskId"]
    }

    fn def(&self) -> ToolDef {
        ToolDef {
            name: TASK_OUTPUT.into(),
            description: Some("Status (running|exited|killed), exit code and output of a background task. wait_seconds blocks until it exits; stop: true kills it.".into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string"},
                    "wait_seconds": {"type": "number", "description": "0-600"},
                    "stop": {"type": "boolean"}
                },
                "required": ["task_id"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let (id, wait, stop) = parse(&input)?;
            let report = if stop {
                global().stop(&id).await
            } else {
                global().output(&id, wait).await
            };
            Ok(report.map_or_else(|| unknown(&id), |r| global().with_evidence(&id, r, ctx)))
        })
    }
}
