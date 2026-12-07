//! The kanban loop: picks To Do/Rework cards from [`crate::kanban`] and runs each as an
//! ordinary backend job in a Discord thread bound to the board's repo.
//! Side effects go through [`Host`] ([`LiveHost`] in the bot, a fake in tests). Doc
//! `docs/kanban.md`.

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::card_job::{self, ThreadPin, TurnOutcome};
use crate::dispatch::commands::JobControl;
use crate::kanban::{
    self, Board, Card, Config, Kanban, STATUS_BLOCKED, STATUS_DONE, STATUS_IN_PROGRESS,
    STATUS_REVIEW, STATUS_REWORK, STATUS_TODO, STATUSES,
};
use crate::kanban_api::Hooks;
use crate::kill_job::JobProcs;
use crate::out::{DISCORD_CHUNK_SIZE, Message, Out, chunk_text};
use crate::session::SessionStore;
use crate::t;
use crate::thread_naming::format_thread_name;

pub type HostFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const COMMAND: &str = "!kanban";
pub const ORPHAN_NOTE: &str = "bot restarted while the card was running";
const REASON_CHARS: usize = 300;
const ANNOUNCE_NOTE_CHARS: usize = 120;

/// `{commit_instruction}` per `commit_policy` (`_COMMIT_INSTRUCTIONS`).
pub const COMMIT_INSTRUCTIONS: [(&str, &str); 4] = [
    (
        "none",
        "do not commit; leave the changes in the working tree",
    ),
    (
        "commit",
        "commit your changes with a clear message; do not push",
    ),
    ("commit_push", "commit your changes and push the branch"),
    (
        "repo_rules",
        "follow the repository rules about committing and pushing; when the repository has no such rule, do nothing",
    ),
];

/// What the runner does to the outside world.
pub trait Host: Send + Sync {
    /// Called once before the loop's first tick (the live host learns the guild).
    fn ready(&self) -> HostFut<'_, ()> {
        Box::pin(async {})
    }
    /// One line in the main channel.
    fn announce<'a>(&'a self, line: &'a str) -> HostFut<'a, ()>;
    /// `text` to `thread`, split at the Discord limit.
    fn post<'a>(&'a self, thread: i64, text: &'a str) -> HostFut<'a, ()>;
    /// The thread exists and is neither archived nor locked.
    fn thread_open(&self, thread: i64) -> HostFut<'_, bool>;
    /// A new thread under the main channel; `None` = no main channel or Discord refused.
    fn create_thread<'a>(&'a self, name: &'a str) -> HostFut<'a, Option<i64>>;
    /// Binds backend, pending repo, model and effort to a new thread.
    fn bind_thread(
        &self,
        thread: i64,
        backend: &str,
        repo: &str,
        model: Option<&str>,
        effort: Option<&str>,
    );
    /// Starts `prompt` as a job in `thread`: its id and a receiver of `(is_error, result)`.
    fn start_job(
        &self,
        thread: i64,
        prompt: String,
        new_thread: bool,
    ) -> Option<(String, oneshot::Receiver<(bool, String)>)>;
    fn kill_job(&self, job_id: &str);
    /// One git command in `repo`; `None` = git failed (non-zero, missing, timeout).
    fn git(&self, repo: &str, args: &[&str]) -> Option<String>;
    /// The main channel's guild, once known.
    fn guild(&self) -> Option<u64>;
}

/// Git state of a repo: Uncommitted (dirty tree), Committed (no upstream or ahead of it),
/// Pushed (in sync). `None` when `git status` itself fails (not a repo, git missing): the
/// reading that as a clean tree would report Committed.
pub fn commit_status(git: impl Fn(&[&str]) -> Option<String>) -> Option<&'static str> {
    if !git(&["status", "--porcelain"])?.trim().is_empty() {
        return Some("Uncommitted");
    }
    let upstream = git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
    if upstream.is_none_or(|u| u.trim().is_empty()) {
        return Some("Committed");
    }
    match git(&["rev-list", "--count", "@{u}..HEAD"]) {
        Some(ahead) if ahead.trim() == "0" => Some("Pushed"),
        _ => Some("Committed"),
    }
}

fn first_chars(text: &str, max: usize) -> String {
    common::text::clip_chars(text, max).to_owned()
}

fn one(key: &str, value: Value) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(key.to_owned(), value);
    map
}

pub struct Runner {
    store: Arc<Kanban>,
    config: Config,
    port: u16,
    data_dir: PathBuf,
    default_backend: String,
    host: Arc<dyn Host>,
    me: Weak<Runner>,
    /// Cards whose bad `depends_on` was already announced (once per process).
    noticed: Mutex<HashSet<i64>>,
}

impl Runner {
    pub fn new(
        store: Arc<Kanban>,
        config: Config,
        port: u16,
        data_dir: PathBuf,
        default_backend: String,
        host: Arc<dyn Host>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            store,
            config,
            port,
            data_dir,
            default_backend,
            host,
            me: me.clone(),
            noticed: Mutex::new(HashSet::new()),
        })
    }

    pub fn page_url(&self) -> String {
        format!("http://127.0.0.1:{}/kanban", self.port)
    }

    pub fn card_url(&self, card_id: i64) -> String {
        format!("{}#card-{card_id}", self.page_url())
    }

    fn url_of(&self, thread: Option<i64>) -> Option<String> {
        let guild = self.host.guild()?;
        Some(format!("https://discord.com/channels/{guild}/{}", thread?))
    }

    pub fn effective_backend(&self, card: &Card, board: &Board) -> String {
        card.backend
            .clone()
            .or_else(|| board.backend.clone())
            .unwrap_or_else(|| self.default_backend.clone())
    }

    /// The template for `status` with the card filled in; values are substituted once, so
    /// braces in card text stay literal. Err = no template or a bad placeholder.
    pub fn build_prompt(&self, card: &Card, board: &Board, status: &str) -> Result<String, String> {
        let _ = board; // silent-ok: unused parameter, not a Result
        let template = kanban::template(&self.data_dir, status)
            .ok_or_else(|| format!("no prompt template for {status}"))?;
        let branch = match &card.branch {
            Some(branch) => {
                format!("create or check out the branch `{branch}` before changing any file")
            }
            None => "follow the repository rules for branch names, or work on the current \
                     branch when the rules say nothing"
                .to_owned(),
        };
        let commit = COMMIT_INSTRUCTIONS
            .iter()
            .find(|(policy, _)| *policy == card.commit_policy)
            .map_or(COMMIT_INSTRUCTIONS[3].1, |(_, text)| text);
        let id = card.id.to_string();
        kanban::render(
            &template,
            &[
                ("card_id", &id),
                ("title", &card.title),
                ("description", &card.description),
                ("folder", card.folder.as_deref().unwrap_or(".")),
                (
                    "acceptance",
                    card.acceptance.as_deref().unwrap_or("(none given)"),
                ),
                ("owner_note", card.note.as_deref().unwrap_or("(none)")),
                ("branch_instruction", &branch),
                ("commit_instruction", commit),
            ],
        )
    }

    /// `🗂️ KB-<id> «title» → status[ — note][ url]` in the main channel.
    async fn announce(&self, card: &Card, note: Option<&str>) {
        let mut line = format!("🗂️ KB-{} «{}» → {}", card.id, card.title, card.status);
        if let Some(note) = note.filter(|n| !n.is_empty()) {
            line.push_str(&format!(" — {}", first_chars(note, ANNOUNCE_NOTE_CHARS)));
        }
        if let Some(url) = self.url_of(card.thread_id) {
            line.push_str(&format!(" {url}"));
        }
        self.host.announce(&line).await;
    }

    async fn block(&self, card_id: i64, reason: &str) -> Option<Card> {
        tracing::warn!(card = card_id, reason, "kanban: card blocked");
        match self
            .store
            .set_status(card_id, STATUS_BLOCKED, "bot", Some(reason), kanban::now())
        {
            Ok(card) => {
                self.announce(&card, Some(reason)).await;
                Some(card)
            }
            Err(err) => {
                tracing::error!(card = card_id, error = %err, "kanban: block failed");
                None
            }
        }
    }

    fn update(&self, card_id: i64, key: &str, value: Value) {
        if let Err(err) = self.store.update_card(card_id, &one(key, value)) {
            tracing::error!(card = card_id, key, error = %err, "kanban: card update failed");
        }
    }

    /// `(thread, is_new)`: the card's thread while open, else a new one bound to the board.
    pub async fn ensure_thread(&self, card: &Card, board: &Board) -> Option<(i64, bool)> {
        if let Some(thread) = card.thread_id
            && self.host.thread_open(thread).await
        {
            return Some((thread, false));
        }
        let backend = self.effective_backend(card, board);
        let title = format!("KB-{} {}", card.id, card.title);
        let name = format_thread_name(&backend, &title, None, None);
        let thread = self.host.create_thread(&name).await?;
        let model = card.model.as_deref().or(board.model.as_deref());
        let effort = card.effort.as_deref().or(board.effort.as_deref());
        self.host
            .bind_thread(thread, &backend, &board.repo_path, model, effort);
        self.update(card.id, "thread_id", json!(thread));
        tracing::info!(card = card.id, thread, backend = %backend, "kanban: thread bound");
        Some((thread, true))
    }

    /// Renders the prompt, binds a thread, moves the card to In Progress and starts its job;
    /// false = the card went to Blocked. The prompt is rendered first so a bad template never
    /// leaves the card In Progress with no job.
    pub async fn start_card(&self, card: &Card, now: f64) -> bool {
        let board = match self.store.get_board(card.board_id) {
            Ok(Some(board)) => board,
            _ => {
                self.block(card.id, "board missing").await;
                return false;
            }
        };
        let status = if card.status == STATUS_REWORK {
            STATUS_REWORK
        } else {
            STATUS_IN_PROGRESS
        };
        let prompt = match self.build_prompt(card, &board, status) {
            Ok(prompt) => prompt,
            Err(err) => {
                self.block(card.id, &format!("prompt template failed: {err}"))
                    .await;
                return false;
            }
        };
        let Some((thread, is_new)) = self.ensure_thread(card, &board).await else {
            self.block(card.id, "no main channel to open a thread")
                .await;
            return false;
        };
        self.update(card.id, "start_at", Value::Null);
        let running = match self
            .store
            .set_status(card.id, STATUS_IN_PROGRESS, "bot", None, now)
        {
            Ok(running) => running,
            Err(err) => {
                tracing::error!(card = card.id, error = %err, "kanban: start failed");
                return false;
            }
        };
        self.announce(&running, None).await;
        let Some((job, done)) = self.host.start_job(thread, prompt, is_new) else {
            self.block(card.id, "job could not start").await;
            return false;
        };
        self.update(card.id, "last_job_id", json!(job));
        tracing::info!(card = card.id, thread, job = %job, template = status, "kanban: card started");
        self.host
            .post(
                thread,
                &format!(
                    "🗂️ card #{} «{}» → In Progress (job `{job}`) · {}",
                    card.id,
                    card.title,
                    self.card_url(card.id)
                ),
            )
            .await;
        let minutes = card.timeout_min.unwrap_or(board.default_timeout_min).max(1);
        let timeout = Duration::from_secs(60 * minutes as u64);
        if let Some(me) = self.me.upgrade() {
            let card_id = card.id;
            tokio::spawn(async move { me.watch_job(card_id, &job, thread, done, timeout).await });
        }
        true
    }

    /// Waits for the job, then Review (diff stat posted) or Blocked (reason posted). A timeout
    /// kills the job. A card deleted or moved meanwhile is left alone.
    pub async fn watch_job(
        &self,
        card_id: i64,
        job_id: &str,
        thread: i64,
        done: oneshot::Receiver<(bool, String)>,
        timeout: Duration,
    ) {
        let (host, kill_id) = (self.host.clone(), job_id.to_owned());
        let kill = Box::new(move || host.kill_job(&kill_id));
        let outcome = card_job::await_turn(done, timeout, kill).await;
        let still_running = matches!(
            self.store.get_card(card_id),
            Ok(Some(ref card)) if card.status == STATUS_IN_PROGRESS
        );
        match outcome {
            TurnOutcome::TimedOut => {
                tracing::warn!(card = card_id, job = %job_id, reason = "timeout, job killed", timeout_s = timeout.as_secs(), "kanban: job timed out");
                if !still_running {
                    return;
                }
                let reason = format!("timed out after {} min", timeout.as_secs() / 60);
                self.block(card_id, &reason).await;
                self.host
                    .post(thread, &format!("❌ card #{card_id} → Blocked: timed out"))
                    .await;
            }
            _ if !still_running => {
                tracing::info!(
                    card = card_id,
                    job = job_id,
                    "kanban: job ended, card moved on"
                );
            }
            TurnOutcome::Done(_) => {
                let stat = match self.repo_of(card_id) {
                    Some(repo) => self.diff_stat(repo).await,
                    None => "(diff failed: board missing)".to_owned(),
                };
                match self
                    .store
                    .set_status(card_id, STATUS_REVIEW, "bot", None, kanban::now())
                {
                    Ok(review) => self.announce(&review, None).await,
                    Err(err) => {
                        tracing::error!(card = card_id, error = %err, "kanban: review failed");
                        return;
                    }
                }
                self.host
                    .post(
                        thread,
                        &format!("🔍 card #{card_id} → Review\n```\n{stat}\n```"),
                    )
                    .await;
            }
            TurnOutcome::Failed(result) => {
                let reason = first_chars(result.trim(), REASON_CHARS);
                let reason = if reason.is_empty() {
                    "job failed".to_owned()
                } else {
                    reason
                };
                self.block(card_id, &reason).await;
                self.host
                    .post(thread, &format!("❌ card #{card_id} → Blocked: {reason}"))
                    .await;
            }
            TurnOutcome::Dropped => {
                tracing::warn!(card = card_id, job = %job_id, reason = "result channel dropped", "kanban: job ended without result");
                let reason = "job ended without a result";
                self.block(card_id, reason).await;
                self.host
                    .post(thread, &format!("❌ card #{card_id} → Blocked: {reason}"))
                    .await;
            }
        }
    }

    fn repo_of(&self, card_id: i64) -> Option<String> {
        let card = self
            .store
            .get_card(card_id)
            .inspect_err(|e| tracing::warn!(card = card_id, error = %e, "kanban: card read failed"))
            .ok()??;
        Some(
            self.store
                .get_board(card.board_id)
                .inspect_err(
                    |e| tracing::warn!(card = card_id, error = %e, "kanban: board read failed"),
                )
                .ok()??
                .repo_path,
        )
    }

    async fn git_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn Host) -> T + Send + 'static,
    ) -> Option<T> {
        let host = self.host.clone();
        match tokio::task::spawn_blocking(move || work(&*host)).await {
            Ok(value) => Some(value),
            Err(err) => {
                tracing::error!(error = %err, "kanban: git task failed");
                None
            }
        }
    }

    /// `git diff HEAD --stat` after marking untracked files intent-to-add.
    async fn diff_stat(&self, repo: String) -> String {
        let stat = self
            .git_blocking(move |host| {
                host.git(&repo, &["add", "--intent-to-add", "--all"]);
                host.git(&repo, &["diff", "HEAD", "--stat"])
            })
            .await
            .flatten();
        stat.unwrap_or_else(|| {
            tracing::warn!("kanban: diff stat failed");
            "(diff failed)".to_owned()
        })
    }

    /// Stores the repo's git state on the card and posts it to `thread` when bound.
    pub async fn record_commit_status(
        &self,
        card_id: i64,
        repo: &str,
        thread: Option<i64>,
    ) -> Option<&'static str> {
        let repo_owned = repo.to_owned();
        let status = self
            .git_blocking(move |host| commit_status(|args| host.git(&repo_owned, args)))
            .await
            .flatten();
        let Some(status) = status else {
            tracing::warn!(
                card = card_id,
                repo,
                "kanban: commit status unknown, git failed"
            );
            return None;
        };
        self.update(card_id, "commit_status", json!(status));
        tracing::info!(card = card_id, status, "kanban: commit status");
        if let Some(thread) = thread {
            self.host
                .post(
                    thread,
                    &format!("🗂️ card #{card_id} commit status: {status}"),
                )
                .await;
        }
        Some(status)
    }

    /// Waits for the Done job (result ignored, timeout included), then records git state.
    pub async fn watch_finish(
        &self,
        card_id: i64,
        job_id: &str,
        thread: i64,
        repo: &str,
        done: oneshot::Receiver<(bool, String)>,
        timeout: Duration,
    ) {
        if tokio::time::timeout(timeout, done).await.is_err() {
            tracing::warn!(card = card_id, job = job_id, "kanban: done job timed out");
            self.host.kill_job(job_id);
        }
        self.record_commit_status(card_id, repo, Some(thread)).await;
    }

    /// Sends the Done prompt (commit/push per policy) to the card's thread; the job id, or
    /// `None` when no prompt was sent (then only the git state is recorded). No status change.
    pub async fn finish_card(&self, card: &Card) -> Option<String> {
        let board = self
            .store
            .get_board(card.board_id)
            .inspect_err(
                |e| tracing::warn!(card = card.id, error = %e, "kanban: board read failed"),
            )
            .ok()??;
        let thread = match card.thread_id {
            Some(thread) if card.commit_policy != "none" => thread,
            _ => {
                self.record_commit_status(card.id, &board.repo_path, card.thread_id)
                    .await;
                return None;
            }
        };
        let prompt = match self.build_prompt(card, &board, STATUS_DONE) {
            Ok(prompt) => prompt,
            Err(err) => {
                tracing::warn!(card = card.id, error = %err, "kanban: done prompt failed");
                self.host
                    .post(
                        thread,
                        &format!("❌ card #{} Done prompt failed: {err}", card.id),
                    )
                    .await;
                self.record_commit_status(card.id, &board.repo_path, Some(thread))
                    .await;
                return None;
            }
        };
        let Some((job, done)) = self.host.start_job(thread, prompt, false) else {
            tracing::warn!(card = card.id, "kanban: done job could not start");
            return None;
        };
        self.update(card.id, "last_job_id", json!(job));
        tracing::info!(card = card.id, job = %job, "kanban: finalising");
        self.host
            .post(
                thread,
                &format!(
                    "🗂️ card #{} «{}» → Done · finalising (job `{job}`)",
                    card.id, card.title
                ),
            )
            .await;
        let minutes = card.timeout_min.unwrap_or(board.default_timeout_min).max(1);
        let timeout = Duration::from_secs(60 * minutes as u64);
        if let Some(me) = self.me.upgrade() {
            let (card_id, job, repo) = (card.id, job.clone(), board.repo_path.clone());
            tokio::spawn(async move {
                me.watch_finish(card_id, &job, thread, &repo, done, timeout)
                    .await
            });
        }
        Some(job)
    }

    /// Starts at most one eligible card: `idle`, `started card #id` or `blocked card #id`.
    pub async fn tick(&self, now: f64) -> String {
        let (cards, boards) = match (self.store.list_cards(None, None), self.store.list_boards()) {
            (Ok(cards), Ok(boards)) => (cards, boards),
            (Err(err), _) | (_, Err(err)) => {
                tracing::error!(error = %err, "kanban: tick failed");
                return "idle".into();
            }
        };
        self.notice_bad_dependencies(&cards).await;
        let board_ids: HashSet<i64> = boards.iter().map(|b| b.id).collect();
        let running: Vec<&Card> = cards
            .iter()
            .filter(|c| c.status == STATUS_IN_PROGRESS)
            .collect();
        let running_boards: HashSet<i64> = running.iter().map(|c| c.board_id).collect();
        let Some(card) = kanban::pick_next(
            &cards,
            &board_ids,
            now,
            self.config.start_delay_s,
            &running_boards,
            running.len(),
            self.config.max_parallel,
        )
        .cloned() else {
            return "idle".into();
        };
        if self.start_card(&card, now).await {
            format!("started card #{}", card.id)
        } else {
            format!("blocked card #{}", card.id)
        }
    }

    async fn notice_bad_dependencies(&self, cards: &[Card]) {
        for id in kanban::bad_dependencies(cards) {
            if !self
                .noticed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id)
            {
                continue;
            }
            let Some(card) = cards.iter().find(|c| c.id == id) else {
                continue;
            };
            let dep = card.depends_on.unwrap_or_default();
            tracing::warn!(
                card = id,
                depends_on = dep,
                "kanban: dependency can never be met"
            );
            let note = format!("depends_on KB-{dep} does not exist; the card never starts");
            self.announce(card, Some(&note)).await;
        }
    }

    /// Cards left In Progress by an earlier process cannot resume: Blocked, announced.
    pub async fn block_orphans(&self) -> Vec<i64> {
        let orphans = self
            .store
            .list_cards(None, Some(STATUS_IN_PROGRESS))
            .unwrap_or_else(|err| {
                tracing::error!(error = %err, "kanban: orphan scan failed");
                Vec::new()
            });
        let mut ids = Vec::new();
        for card in orphans {
            if self.block(card.id, ORPHAN_NOTE).await.is_some() {
                ids.push(card.id);
            }
        }
        if !ids.is_empty() {
            tracing::info!(cards = ?ids, "kanban: blocked orphan cards");
        }
        ids
    }

    /// Orphans first, then a tick every `KANBAN_POLL_S` while the switch is on.
    pub async fn run_loop(self: Arc<Self>) {
        self.host.ready().await;
        self.block_orphans().await;
        tracing::info!(
            poll_s = self.config.poll_s,
            max_parallel = self.config.max_parallel,
            "kanban: loop started"
        );
        loop {
            tokio::time::sleep(Duration::from_secs(self.config.poll_s)).await;
            if !self.store.loop_enabled() {
                continue;
            }
            let outcome = self.tick(kanban::now()).await;
            if outcome != "idle" {
                tracing::info!(outcome = %outcome, "kanban: tick");
            }
        }
    }

    fn help_text() -> String {
        [
            format!("**`{COMMAND}`** — Kanban board"),
            t!(
                th: format!(
                    "- `{COMMAND}` / `{COMMAND} status` — board, จำนวนการ์ดต่อสถานะ, การ์ดที่กำลังทำและที่รอ"
                ),
                en: format!(
                    "- `{COMMAND}` / `{COMMAND} status` — boards, cards per status, cards in progress and waiting"
                )
            ),
            t!(
                th: format!("- `{COMMAND} on` / `{COMMAND} off` — เปิด/ปิด loop ที่หยิบการ์ดเริ่มงาน"),
                en: format!("- `{COMMAND} on` / `{COMMAND} off` — turn the loop that picks up cards on/off")
            ),
            t!(
                th: format!("- `{COMMAND} start <id>` — ให้ KB-<id> เริ่มในรอบถัดไป"),
                en: format!("- `{COMMAND} start <id>` — start KB-<id> in the next round")
            ),
            t!(
                th: format!("- `{COMMAND} web` — ลิงก์หน้า web"),
                en: format!("- `{COMMAND} web` — web page link")
            ),
            t!(
                th: format!("- `{COMMAND} help` — ดูคำสั่งนี้"),
                en: format!("- `{COMMAND} help` — show this help")
            ),
        ]
        .join("\n")
    }

    fn status_text(&self) -> String {
        let boards = self.store.list_boards().unwrap_or_else(|e| {
            tracing::warn!(error = %e, reason = "status shows no boards", "kanban: boards read failed");
            Vec::new()
        });
        let cards = self.store.list_cards(None, None).unwrap_or_else(|e| {
            tracing::warn!(error = %e, reason = "status shows no cards", "kanban: cards read failed");
            Vec::new()
        });
        let now = kanban::now();
        let mut lines: Vec<String> = boards
            .iter()
            .map(|b| format!("{} ({})", b.name, b.repo_path))
            .collect();
        if lines.is_empty() {
            lines.push(t!(th: "ไม่มี board", en: "No boards").into());
        }
        lines.push(
            STATUSES
                .iter()
                .map(|s| format!("{s} {}", cards.iter().filter(|c| c.status == *s).count()))
                .collect::<Vec<_>>()
                .join(" · "),
        );
        for c in &cards {
            if c.status == STATUS_IN_PROGRESS {
                let url = self
                    .url_of(c.thread_id)
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default(); // silent-ok: Option, no thread url means no suffix
                lines.push(format!("KB-{} {}{url}", c.id, c.title));
            } else if c.status == STATUS_TODO || c.status == STATUS_REWORK {
                let wait = kanban::not_before(c, self.config.start_delay_s) - now;
                let minutes = (wait / 60.0).floor().max(0.0) as i64;
                lines.push(format!("KB-{} {} — starts in {minutes}m", c.id, c.title));
            }
        }
        lines.join("\n")
    }

    /// The reply to `!kanban ...` (owner-only: the dispatcher drops other authors).
    pub async fn command(&self, content: &str) -> String {
        let parts: Vec<&str> = content.split_whitespace().collect();
        let action = parts.get(1).map_or("status".into(), |a| a.to_lowercase());
        let argument = parts.get(2).copied().unwrap_or_default();
        tracing::info!(action = %action, "cmd: kanban");
        match action.as_str() {
            "status" => self.status_text(),
            "on" | "off" => {
                let on = action == "on";
                if let Err(err) = self.store.set_loop_enabled(on) {
                    tracing::error!(error = %err, "kanban: loop switch not saved");
                    return t!(
                        th: format!("❌ บันทึกไม่ได้: {err}"),
                        en: format!("❌ Could not save: {err}")
                    );
                }
                tracing::info!(on, "kanban: loop switch");
                if on {
                    t!(th: "✅ เปิด kanban loop แล้ว", en: "✅ Kanban loop is on").into()
                } else {
                    t!(
                        th: format!("🚫 ปิด kanban loop แล้ว — เปิดใหม่ด้วย `{COMMAND} on`"),
                        en: format!("🚫 Kanban loop is off — turn it on again with `{COMMAND} on`")
                    )
                }
            }
            "web" => self.page_url(),
            "start" => {
                let upper = argument.to_uppercase();
                let digits = upper.strip_prefix("KB-").unwrap_or(&upper);
                let id = digits
                    .parse::<i64>()
                    .ok()
                    .filter(|_| digits.chars().all(|c| c.is_ascii_digit()));
                match id {
                    None => t!(
                        th: format!("❌ ใช้: `{COMMAND} start <id>`"),
                        en: format!("❌ Use: `{COMMAND} start <id>`")
                    ),
                    Some(id) => match self.store.get_card(id) {
                        Ok(Some(_)) => match self
                            .store
                            .update_card(id, &one("start_at", json!(kanban::now())))
                        {
                            Ok(_) => t!(
                                th: format!("✅ KB-{digits} จะเริ่มรอบถัดไป"),
                                en: format!("✅ KB-{digits} will start in the next round")
                            ),
                            Err(err) => format!("❌ {err}"),
                        },
                        _ => t!(
                            th: format!("❌ ไม่พบ KB-{digits}"),
                            en: format!("❌ KB-{digits} not found")
                        ),
                    },
                }
            }
            _ => Self::help_text(),
        }
    }
}

impl Hooks for Runner {
    fn card_done(&self, card: Card) {
        let (Some(me), Ok(handle)) = (self.me.upgrade(), tokio::runtime::Handle::try_current())
        else {
            tracing::warn!(card = card.id, "kanban: no runtime, Done not finalised");
            return;
        };
        handle.spawn(async move {
            me.finish_card(&card).await;
        });
    }

    fn kill_job(&self, job_id: &str) {
        tracing::info!(job = job_id, "kanban: kill job");
        self.host.kill_job(job_id);
    }

    fn thread_url(&self, thread_id: i64) -> Option<String> {
        self.url_of(Some(thread_id))
    }
}

// ponytail: one runner per process, read by the `!kanban` arm; a Commands field would do once
// the parallel branches have merged.
static INSTALLED: OnceLock<Arc<Runner>> = OnceLock::new();

pub fn install(runner: Arc<Runner>) {
    if INSTALLED.set(runner).is_err() {
        tracing::warn!("kanban: runner already installed, second one ignored");
    }
}

pub fn installed() -> Option<Arc<Runner>> {
    INSTALLED.get().cloned()
}

/// [`Host`] over Discord, the session store and the job runner.
pub struct LiveHost {
    pub out: Out,
    pub main: Option<Id<ChannelMarker>>,
    pub sessions: Arc<SessionStore>,
    pub jobs: Arc<dyn JobControl>,
    pub procs: Arc<JobProcs>,
    pub guild: OnceLock<u64>,
}

use crate::dispatch::channel_id;

impl LiveHost {
    async fn send(
        &self,
        channel: Id<ChannelMarker>,
        text: &str,
    ) -> Option<Id<twilight_model::id::marker::MessageMarker>> {
        let mut last = None;
        for chunk in chunk_text(text, DISCORD_CHUNK_SIZE) {
            let message = Message {
                content: chunk,
                ..Message::default()
            };
            match self.out.send(channel, &message).await {
                Ok(id) => last = Some(id),
                Err(err) => {
                    tracing::warn!(channel = channel.get(), error = %err, "kanban: message not sent");
                    return None;
                }
            }
        }
        last
    }
}

impl Host for LiveHost {
    fn ready(&self) -> HostFut<'_, ()> {
        Box::pin(async move {
            let Some(main) = self.main else { return };
            match self.out.guild_of(main).await {
                Ok(Some(guild)) => {
                    let _ = self.guild.set(guild.get());
                }
                Ok(None) => tracing::warn!("kanban: main channel has no guild, no thread links"),
                Err(err) => {
                    tracing::warn!(error = %err, "kanban: guild lookup failed, no thread links")
                }
            }
        })
    }

    fn announce<'a>(&'a self, line: &'a str) -> HostFut<'a, ()> {
        Box::pin(async move {
            match self.main {
                Some(main) => {
                    self.send(main, line).await;
                }
                None => tracing::warn!("kanban: no main channel, not announced"),
            }
        })
    }

    fn post<'a>(&'a self, thread: i64, text: &'a str) -> HostFut<'a, ()> {
        Box::pin(async move {
            match channel_id(thread) {
                Some(channel) => {
                    self.send(channel, text).await;
                }
                None => tracing::warn!(thread, "kanban: bad thread id, post dropped"),
            }
        })
    }

    fn thread_open(&self, thread: i64) -> HostFut<'_, bool> {
        Box::pin(async move {
            let Some(channel) = channel_id(thread) else {
                return false;
            };
            crate::thread_presence::presence(&self.out, channel)
                .await
                .is_ok_and(crate::thread_presence::accepts_posts)
        })
    }

    fn create_thread<'a>(&'a self, name: &'a str) -> HostFut<'a, Option<i64>> {
        Box::pin(async move {
            let main = self.main?.get();
            let header = format!("🗂️ {name}");
            let thread = card_job::open_starter_thread(&self.out, main, &header, name).await?;
            i64::try_from(thread).ok()
        })
    }

    fn bind_thread(
        &self,
        thread: i64,
        backend: &str,
        repo: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) {
        let pin = ThreadPin {
            backend,
            repo,
            model,
            effort,
        };
        card_job::bind(&self.sessions, thread as u64, &pin);
    }

    fn start_job(
        &self,
        thread: i64,
        prompt: String,
        new_thread: bool,
    ) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        let Ok(channel) = u64::try_from(thread) else {
            tracing::error!(
                thread,
                reason = "negative thread id",
                "kanban: job not started"
            );
            return None;
        };
        card_job::start_watched(&*self.jobs, channel, prompt, new_thread)
    }

    fn kill_job(&self, job_id: &str) {
        card_job::kill(&self.procs, job_id);
    }

    fn git(&self, repo: &str, args: &[&str]) -> Option<String> {
        // Not `SystemGit::run`: it maps empty output to None, so a clean tree read as a failure.
        crate::verify_gate::git(repo, args).map(|out| out.trim().to_owned())
    }

    fn guild(&self) -> Option<u64> {
        self.guild.get().copied()
    }
}
