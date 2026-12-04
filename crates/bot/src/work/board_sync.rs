//! `!work sync` (docs/work-board.md): mirrors Azure Boards Sprint Taskboards into the
//! `azdo_board_*` tables ([`super::board`]). Read-only towards AzDO; one sync at a time.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use twilight_model::channel::message::Embed;
use twilight_model::channel::message::embed::EmbedField;

use super::azdo::{Azdo, AzdoConfig, AzdoError};
use super::board::{
    self, BoardStore, CommentRow, ItemRow, MINE, PARENT, RunCounts, ScopeWrite, SprintRow, TypeRow,
};

/// The progress card (docs/work-board.md, Progress card): finished steps numbered, the running
/// one marked ⏳, `⏱️` elapsed (frozen once `outcome` is set), and on a final state the counts
/// and the `/work` `url`. Pure: `now` is the caller's clock.
pub fn progress_embed(p: &SyncProgress, now: Instant, url: &str) -> Embed {
    use crate::live_progress::{DESCRIPTION_BUDGET, author, embed, format_elapsed, tail_block};
    let mut lines: Vec<String> = p
        .steps
        .iter()
        .map(|s| {
            let icon = if s.ok { "✅" } else { "❌" };
            if s.scope.is_empty() {
                format!("{icon} {}", s.text)
            } else {
                format!("{icon} {} · {}", s.scope, s.text)
            }
        })
        .collect();
    if let Some(current) = &p.current {
        lines.push(format!("⏳ {current}"));
    }
    if lines.is_empty() {
        lines.push("⏳ …".to_owned());
    }
    let title = match p.outcome {
        None => crate::t!(th: "🔄 sync Azure Boards…", en: "🔄 Syncing Azure Boards…"),
        Some(Outcome::Ok) => crate::t!(th: "✅ sync เสร็จ", en: "✅ Sync done"),
        Some(Outcome::Partial) => {
            crate::t!(th: "⚠️ sync บางส่วนไม่สำเร็จ", en: "⚠️ Sync partly failed")
        }
        Some(Outcome::Failed) => crate::t!(th: "❌ sync ไม่สำเร็จ", en: "❌ Sync failed"),
    };
    let mut card = embed(None, &tail_block(&lines, DESCRIPTION_BUDGET));
    card.author = author(title.to_owned());
    let elapsed = p.ended.unwrap_or(now).saturating_duration_since(p.started);
    card.fields.push(EmbedField {
        inline: false,
        name: "⏱️".to_owned(),
        value: format_elapsed(elapsed.as_secs_f64()),
    });
    if let Some(r) = &p.report {
        let mut value = crate::t!(
            th: format!("{} team · {} sprint · {} การ์ด (แม่ {}) · {} คอมเมนต์\n{url}", r.scopes, r.sprints, r.items, r.parents, r.comments),
            en: format!("{} teams · {} sprints · {} cards ({} parents) · {} comments\n{url}", r.scopes, r.sprints, r.items, r.parents, r.comments),
        );
        for (scope, error) in &r.failed {
            value.push_str(&format!("\n⚠️ {scope}: {error}"));
        }
        card.fields.push(EmbedField {
            inline: false,
            name: crate::t!(th: "สรุป", en: "Summary").to_owned(),
            value: common::text::clip_chars(&value, crate::live_progress::FIELD_MAX).to_owned(),
        });
    }
    card
}

/// One finished run.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SyncReport {
    pub run_id: i64,
    /// Scopes that committed.
    pub scopes: usize,
    pub sprints: usize,
    /// Distinct items stored (cards and parents).
    pub items: usize,
    /// Items stored only as a parent.
    pub parents: usize,
    /// Comments read this run.
    pub comments: usize,
    pub ms: u128,
    /// `(scope, error)` of scopes that failed; their previous rows are kept.
    pub failed: Vec<(String, String)>,
}

/// One project's types within one run: the `workitemtypes` list, the process id and each seen
/// type's `(icon_svg, layout_json)`, so a second scope of the project reads none of them again.
#[derive(Default)]
struct ProjectTypes {
    list: Vec<Value>,
    /// `None` = not read yet; `Some(None)` = no process id / unavailable.
    process: Option<Option<String>>,
    assets: HashMap<String, (String, String)>,
}

/// One finished step of a sync (`scope` empty = the whole run).
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub scope: String,
    pub text: String,
    pub ok: bool,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// At least one scope committed and at least one failed.
    Partial,
    Failed,
}

/// What the progress card shows (docs/work-board.md, Progress card); published through
/// [`BoardSync::subscribe`].
#[derive(Clone, Debug)]
pub struct SyncProgress {
    pub run_id: i64,
    pub started: Instant,
    pub steps: Vec<Step>,
    /// The step running now.
    pub current: Option<String>,
    pub outcome: Option<Outcome>,
    /// When `outcome` was set: freezes the elapsed time.
    pub ended: Option<Instant>,
    /// Set with `outcome`.
    pub report: Option<SyncReport>,
}

#[derive(Default)]
struct ScopeCounts {
    sprints: usize,
    items: usize,
    parents: usize,
    comments: usize,
}

pub struct BoardSync {
    azdo: Azdo,
    store: Arc<BoardStore>,
    /// `(project, team)`.
    scopes: Vec<(String, String)>,
    assignee: String,
    lock: tokio::sync::Mutex<()>,
    /// `None` = no sync since boot. A watch of the latest state, not a stream of events: the
    /// card driver only needs the newest snapshot and never slows the sync.
    progress: tokio::sync::watch::Sender<Option<SyncProgress>>,
}

/// `"<Project>/<Team>"` entries; empty = the configured `project` + `team`. An entry without a
/// `/` is skipped with a WARN.
pub fn parse_scopes(raw: &[String], project: &str, team: &str) -> Vec<(String, String)> {
    if raw.is_empty() {
        return vec![(project.to_owned(), team.to_owned())];
    }
    raw.iter()
        .filter_map(|entry| match entry.split_once('/') {
            Some((p, t)) if !p.trim().is_empty() && !t.trim().is_empty() => {
                Some((p.trim().to_owned(), t.trim().to_owned()))
            }
            _ => {
                tracing::warn!(target: "bot::work", entry = %entry, reason = "not <Project>/<Team>", next = "entry skipped", "work-board: scope skipped");
                None
            }
        })
        .collect()
}

impl BoardSync {
    /// `assignee` = the resolved `sync_assignee` (empty = `!work sync` refuses).
    pub fn new(
        cfg: AzdoConfig,
        store: Arc<BoardStore>,
        scopes: Vec<(String, String)>,
        assignee: &str,
    ) -> Self {
        Self {
            azdo: Azdo::new(cfg),
            store,
            scopes,
            assignee: assignee.trim().to_owned(),
            lock: tokio::sync::Mutex::new(()),
            progress: tokio::sync::watch::channel(None).0,
        }
    }

    /// The live state of the current or last sync; changes at every step.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Option<SyncProgress>> {
        self.progress.subscribe()
    }

    /// Sets the running step.
    fn begin(&self, text: String) {
        self.progress.send_modify(|p| {
            if let Some(p) = p {
                p.current = Some(text);
            }
        });
    }

    /// Finishes the running step.
    fn step(&self, scope: &str, text: String, ok: bool) {
        self.progress.send_modify(|p| {
            if let Some(p) = p {
                p.steps.push(Step {
                    scope: scope.to_owned(),
                    text,
                    ok,
                });
                p.current = None;
            }
        });
    }

    pub fn store(&self) -> &Arc<BoardStore> {
        &self.store
    }

    /// The AzDO client (the `/work` attachment proxy reuses its PAT and `org_url` rule).
    pub fn azdo(&self) -> &Azdo {
        &self.azdo
    }

    /// A sync is running.
    pub fn busy(&self) -> bool {
        self.lock.try_lock().is_err()
    }

    /// The first config key a sync needs that is empty; `None` = ready.
    pub fn missing(&self) -> Option<&'static str> {
        let cfg = self.azdo.config();
        if cfg.org_url.is_empty() {
            return Some("AZDO_ORG_URL");
        }
        if cfg.pat.is_empty() {
            return Some("AZDO_PAT");
        }
        if self.assignee.is_empty() {
            return Some("AZDO_SYNC_ASSIGNEE");
        }
        // `Azdo::require` rejects every call while `AZDO_PROJECT` is empty, scoped or not.
        if cfg.project.is_empty()
            || self.scopes.is_empty()
            || self.scopes.iter().any(|(p, _)| p.is_empty())
        {
            return Some("AZDO_PROJECT");
        }
        if self.scopes.iter().any(|(_, t)| t.is_empty()) {
            return Some("AZDO_TEAM");
        }
        None
    }

    /// One sync of every scope. `Err` = not configured, busy, or every scope failed (the first
    /// scope's error); a partial run is `Ok` with `failed` filled.
    pub async fn run(&self) -> Result<SyncReport, AzdoError> {
        if let Some(key) = self.missing() {
            tracing::warn!(target: "bot::work", key, next = "no HTTP call", "work-board: sync not configured");
            return Err(AzdoError::Other(format!("{key} is empty")));
        }
        let Ok(_guard) = self.lock.try_lock() else {
            tracing::info!(target: "bot::work", "work-board: sync busy");
            return Err(AzdoError::Other("a sync is already running".to_owned()));
        };
        // The idle self-restart killed a sync 10 s in (docs/designs/work-sync-progress.md).
        let _busy = common::busy::hold("work-sync");
        let started = Instant::now();
        let run_id = self
            .store
            .start_run(board::unix_now())
            .inspect_err(|e| tracing::error!(target: "bot::work", op = "start_run", error = %e, next = "sync continues without a run row", "work-board: store write failed"))
            .unwrap_or(0);
        tracing::info!(target: "bot::work", run_id, scopes = self.scopes.len(), assignee = %self.assignee, "work-board: sync start");
        self.progress.send_replace(Some(SyncProgress {
            run_id,
            started,
            steps: Vec::new(),
            current: Some(crate::t!(th: "เริ่ม…", en: "starting…").to_owned()),
            outcome: None,
            ended: None,
            report: None,
        }));
        let mut report = SyncReport {
            run_id,
            ..SyncReport::default()
        };
        let mut first_error: Option<AzdoError> = None;
        let mut item_ids = HashSet::new();
        let mut mine_ids = HashSet::new();
        let mut types_cache: HashMap<String, ProjectTypes> = HashMap::new();
        let mut revs = self.store.revs().unwrap_or_else(|e| {
            tracing::error!(target: "bot::work", op = "revs", error = %e, next = "every comment thread is re-read", "work-board: store write failed");
            HashMap::new()
        });
        for (project, team) in &self.scopes {
            let scope = format!("{project}/{team}");
            let scope_started = Instant::now();
            let cache = types_cache.entry(project.clone()).or_default();
            match self.sync_scope(&scope, project, team, &revs, cache).await {
                Ok((write, counts)) => {
                    match self.store.write_scope(&write, board::unix_now()) {
                        Ok(()) => {
                            self.step(
                            &scope,
                            crate::t!(
                                th: format!("เขียน store: {} sprint, {} การ์ด, {} คอมเมนต์", counts.sprints, counts.items, counts.comments),
                                en: format!("store: {} sprints, {} items, {} comments written", counts.sprints, counts.items, counts.comments),
                            ),
                            true,
                        );
                            // An item shared with a later scope: its comments are stored now.
                            revs.extend(write.items.iter().map(|i| (i.id, i.rev)));
                            report.scopes += 1;
                            report.sprints += counts.sprints;
                            report.comments += counts.comments;
                            for m in &write.members {
                                item_ids.insert(m.1);
                                if m.2 == MINE {
                                    mine_ids.insert(m.1);
                                }
                            }
                            tracing::info!(target: "bot::work", scope = %scope, sprints = counts.sprints, items = counts.items, parents = counts.parents, comments_read = counts.comments, ms = scope_started.elapsed().as_millis() as u64, "work-board: scope synced");
                        }
                        Err(e) => {
                            tracing::error!(target: "bot::work", op = "write_scope", scope = %scope, error = %e, error_debug = ?e, next = "previous rows kept, last_error recorded", "work-board: store write failed");
                            let error = format!("store: {e}");
                            if let Err(w) = self.store.record_error(&scope, project, team, &error) {
                                tracing::error!(target: "bot::work", op = "record_error", scope = %scope, error = %w, "work-board: store write failed");
                            }
                            self.step(&scope, crate::t!(th: format!("store ไม่สำเร็จ: {e}"), en: format!("store: {e}")), false);
                            report.failed.push((scope.clone(), e.to_string()));
                            first_error.get_or_insert(AzdoError::Other(format!("store: {e}")));
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(target: "bot::work", scope = %scope, error = %e, next = "previous rows kept", "work-board: scope failed");
                    self.step(&scope, e.to_string(), false);
                    if let Err(w) = self
                        .store
                        .record_error(&scope, project, team, &e.to_string())
                    {
                        tracing::error!(target: "bot::work", op = "record_error", scope = %scope, error = %w, "work-board: store write failed");
                    }
                    report.failed.push((scope.clone(), e.to_string()));
                    first_error.get_or_insert(e);
                }
            }
        }
        report.items = item_ids.len();
        // A parent that is also a card on another sprint counts as a card.
        report.parents = item_ids.difference(&mine_ids).count();
        if report.failed.is_empty() {
            self.begin(crate::t!(th: "ล้างการ์ดเก่า", en: "prune").to_owned());
            match self.store.prune() {
                Ok(removed) => {
                    tracing::info!(target: "bot::work", removed, "work-board: pruned");
                    self.step("", crate::t!(th: format!("ล้างการ์ดเก่า: ลบ {removed}"), en: format!("prune: {removed} stale items removed")), true);
                }
                Err(e) => {
                    tracing::error!(target: "bot::work", op = "prune", error = %e, next = "stale items stay until the next sync", "work-board: store write failed");
                    self.step(
                        "",
                        crate::t!(th: format!("ล้างการ์ดเก่าไม่สำเร็จ: {e}"), en: format!("prune: {e}")),
                        false,
                    );
                }
            }
        }
        report.ms = started.elapsed().as_millis();
        let ok = report.failed.is_empty();
        let error = report
            .failed
            .iter()
            .map(|(s, e)| format!("{s}: {e}"))
            .collect::<Vec<_>>()
            .join("; ");
        let counts = RunCounts {
            ok,
            scopes: report.scopes,
            sprints: report.sprints,
            items: report.items,
            comments: report.comments,
        };
        if let Err(e) = self
            .store
            .finish_run(run_id, board::unix_now(), counts, &error)
        {
            tracing::error!(target: "bot::work", op = "finish_run", run_id, error = %e, "work-board: store write failed");
        }
        tracing::info!(target: "bot::work", run_id, ok, scopes = report.scopes, failed = report.failed.len(), sprints = report.sprints, items = report.items, parents = report.parents, comments = report.comments, ms = report.ms as u64, "work-board: sync done");
        let outcome = match (ok, report.scopes) {
            (true, _) => Outcome::Ok,
            (false, 0) => Outcome::Failed,
            (false, _) => Outcome::Partial,
        };
        self.progress.send_modify(|p| {
            if let Some(p) = p {
                p.current = None;
                p.outcome = Some(outcome);
                p.ended = Some(Instant::now());
                p.report = Some(report.clone());
            }
        });
        match first_error {
            Some(e) if report.scopes == 0 => Err(e),
            _ => Ok(report),
        }
    }

    async fn sync_scope(
        &self,
        scope: &str,
        project: &str,
        team: &str,
        revs: &HashMap<i64, i64>,
        cache: &mut ProjectTypes,
    ) -> Result<(ScopeWrite, ScopeCounts), AzdoError> {
        let azdo = &self.azdo;
        let org_url = azdo.config().org_url.clone();
        // 1. Sprints.
        self.begin(crate::t!(th: format!("{scope} · sprint"), en: format!("{scope} · sprints")));
        let mut skipped = 0;
        let mut sprints = Vec::new();
        for node in azdo.team_iterations(project, team).await? {
            let name = node["name"].as_str().unwrap_or("");
            match board::sprint_number(name) {
                Ok(number) => sprints.push(SprintRow {
                    iteration_id: node["id"].as_str().unwrap_or("").to_owned(),
                    name: name.to_owned(),
                    number,
                    path: node["path"].as_str().unwrap_or("").to_owned(),
                    start_date: node["attributes"]["startDate"].as_str().map(str::to_owned),
                    finish_date: node["attributes"]["finishDate"].as_str().map(str::to_owned),
                    time_frame: node["attributes"]["timeFrame"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                }),
                Err(reason) => {
                    skipped += 1;
                    tracing::info!(target: "bot::work", scope, name = %name, reason, "work-board: sprint skipped");
                }
            }
        }
        sprints.retain(|s| !s.iteration_id.is_empty());
        self.step(
            scope,
            crate::t!(
                th: format!("sprint: เก็บ {}, ข้าม {skipped} (ไม่ใช่ `Sp N`)", sprints.len()),
                en: format!("sprints: {} kept, {skipped} skipped (not `Sp N`)", sprints.len()),
            ),
            true,
        );
        self.begin(crate::t!(th: format!("{scope} · คอลัมน์ + ตั้งค่า"), en: format!("{scope} · columns + settings")));
        // 2. Columns + working days.
        let columns = azdo.taskboard_columns(project, team).await?;
        let settings = azdo.team_settings(project, team).await?;
        self.step(
            scope,
            crate::t!(th: format!("คอลัมน์: อ่าน {} + วันทำงาน", columns.len()), en: format!("columns: {} read, working days read", columns.len())),
            true,
        );
        // 3. Ids per sprint.
        let mut per_sprint: Vec<(String, Vec<i64>)> = Vec::new();
        for (i, s) in sprints.iter().enumerate() {
            self.begin(crate::t!(
                th: format!("{scope} · id ของ sprint {}/{}", i + 1, sprints.len()),
                en: format!("{scope} · ids of sprint {}/{}", i + 1, sprints.len()),
            ));
            let ids = azdo
                .iteration_item_ids(project, team, &s.iteration_id)
                .await?;
            per_sprint.push((s.iteration_id.clone(), ids));
        }
        self.step(
            scope,
            {
                let (n, sprints) = (per_sprint.iter().map(|(_, ids)| ids.len()).sum::<usize>(), per_sprint.len());
                crate::t!(th: format!("id: {n} ใน {sprints} sprint"), en: format!("ids: {n} on {sprints} sprints"))
            },
            true,
        );
        // 4. Every id once, `$expand=all`.
        let all: Vec<i64> = per_sprint
            .iter()
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.begin(crate::t!(th: format!("{scope} · การ์ด ({})", all.len()), en: format!("{scope} · items ({})", all.len())));
        let mut raw: HashMap<i64, ItemRow> = HashMap::new();
        for v in azdo.fetch_raw(project, &all).await? {
            if let Some(item) = ItemRow::from_raw(&v, project, &org_url) {
                raw.insert(item.id, item);
            }
        }
        self.step(scope, crate::t!(th: format!("การ์ด: อ่าน {}", raw.len()), en: format!("items: {} read", raw.len())), true);
        let is_mine = |item: &ItemRow| item.assigned_mail.eq_ignore_ascii_case(&self.assignee);
        let mut members: Vec<(String, i64, &'static str)> = Vec::new();
        let mut wanted_parents: Vec<(String, i64, i64)> = Vec::new();
        for (iteration, ids) in &per_sprint {
            let mine: HashSet<i64> = ids
                .iter()
                .filter(|id| raw.get(id).is_some_and(is_mine))
                .copied()
                .collect();
            for id in ids.iter().filter(|id| mine.contains(id)) {
                members.push((iteration.clone(), *id, MINE));
                if let Some(parent) = raw[id].parent_id.filter(|p| !mine.contains(p)) {
                    wanted_parents.push((iteration.clone(), *id, parent));
                }
            }
        }
        // 5. Parents not read yet (another sprint, or no sprint).
        let missing: Vec<i64> = wanted_parents
            .iter()
            .map(|w| w.2)
            .filter(|p| !raw.contains_key(p))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !missing.is_empty() {
            self.begin(crate::t!(th: format!("{scope} · การ์ดแม่ ({})", missing.len()), en: format!("{scope} · parents ({})", missing.len())));
            for v in azdo.fetch_raw(project, &missing).await? {
                if let Some(item) = ItemRow::from_raw(&v, project, &org_url) {
                    raw.insert(item.id, item);
                }
            }
            self.step(scope, crate::t!(th: format!("การ์ดแม่: อ่าน {}", missing.len()), en: format!("parents: {} read", missing.len())), true);
        }
        let mut seen = HashSet::new();
        for (iteration, child, parent) in &wanted_parents {
            if !raw.contains_key(parent) {
                tracing::warn!(target: "bot::work", scope, child, parent, next = "card shown without its parent", "work-board: parent unreadable");
                continue;
            }
            if seen.insert((iteration.clone(), *parent)) {
                members.push((iteration.clone(), *parent, PARENT));
            }
        }
        let kept: BTreeSet<i64> = members.iter().map(|m| m.1).collect();
        let items: Vec<ItemRow> = kept.iter().filter_map(|id| raw.remove(id)).collect();
        // 6. Types (colour, states; icon + layout for the types seen).
        self.begin(crate::t!(th: format!("{scope} · ชนิดการ์ด"), en: format!("{scope} · types")));
        let seen_types: HashSet<String> = items.iter().map(|i| i.work_item_type.clone()).collect();
        let types = self.types(scope, project, &seen_types, cache).await?;
        self.step(scope, crate::t!(th: format!("ชนิดการ์ด: อ่าน {}", types.len()), en: format!("types: {} read", types.len())), true);
        // 7. Comments of new or changed items.
        let mut comments = Vec::new();
        let mut read = 0;
        let changed: Vec<&ItemRow> = items
            .iter()
            .filter(|i| revs.get(&i.id) != Some(&i.rev))
            .collect();
        for (i, item) in changed.iter().enumerate() {
            self.begin(crate::t!(th: format!("{scope} · คอมเมนต์ {}/{}", i + 1, changed.len()), en: format!("{scope} · comments {}/{}", i + 1, changed.len())));
            let list: Vec<CommentRow> = azdo
                .comments_raw(project, item.id)
                .await?
                .iter()
                .filter_map(CommentRow::from_raw)
                .collect();
            read += list.len();
            comments.push((item.id, list));
        }
        self.step(
            scope,
            crate::t!(th: format!("คอมเมนต์: อ่าน {read} จาก {} การ์ดที่เปลี่ยน", changed.len()), en: format!("comments: {read} read on {} changed items", changed.len())),
            true,
        );
        self.begin(
            crate::t!(th: format!("{scope} · เขียน store"), en: format!("{scope} · store write")),
        );
        let parents = members
            .iter()
            .filter(|m| m.2 == PARENT)
            .map(|m| m.1)
            .collect::<HashSet<_>>()
            .len();
        let counts = ScopeCounts {
            sprints: sprints.len(),
            items: items.len(),
            parents,
            comments: read,
        };
        Ok((
            ScopeWrite {
                scope: scope.to_owned(),
                project: project.to_owned(),
                team: team.to_owned(),
                columns_json: Value::Array(columns).to_string(),
                working_days: settings["workingDays"].to_string().replace("null", "[]"),
                sprints,
                items,
                members,
                types,
                comments,
            },
            counts,
        ))
    }

    async fn types(
        &self,
        scope: &str,
        project: &str,
        seen: &HashSet<String>,
        cache: &mut ProjectTypes,
    ) -> Result<Vec<TypeRow>, AzdoError> {
        let azdo = &self.azdo;
        if cache.list.is_empty() {
            cache.list = azdo.work_item_types(project).await?;
        }
        if cache.process.is_none() && !seen.is_empty() {
            cache.process = Some(match azdo.process_id(project).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(target: "bot::work", scope, project, status = %e, next = "generic layout", "work-board: layout unavailable");
                    None
                }
            });
        }
        let process = cache.process.clone().flatten();
        let mut out = Vec::new();
        for t in &cache.list {
            let name = t["name"].as_str().unwrap_or("").to_owned();
            if name.is_empty() {
                continue;
            }
            let ref_name = t["referenceName"].as_str().unwrap_or("").to_owned();
            let states: Vec<Value> = t["states"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| {
                    serde_json::json!({
                        "name": s["name"].as_str().unwrap_or(""),
                        "color": s["color"].as_str().unwrap_or(""),
                        "category": s["category"].as_str().unwrap_or(""),
                    })
                })
                .collect();
            let (mut icon_svg, mut layout_json) = (String::new(), String::new());
            if let Some((icon, layout)) = cache.assets.get(&name) {
                (icon_svg, layout_json) = (icon.clone(), layout.clone());
            } else if seen.contains(&name) {
                if let Some(url) = t["icon"]["url"].as_str().filter(|u| !u.is_empty()) {
                    match azdo.get_bytes(url, "image/svg+xml").await {
                        Ok(bytes) => icon_svg = String::from_utf8_lossy(&bytes).into_owned(),
                        Err(e) => {
                            tracing::warn!(target: "bot::work", scope, work_item_type = %name, error = %e, next = "no icon", "work-board: icon unavailable");
                        }
                    }
                }
                if let Some(process) = &process {
                    match azdo.type_layout(process, &ref_name).await {
                        Ok(layout) => layout_json = layout.to_string(),
                        Err(e) => {
                            tracing::warn!(target: "bot::work", scope, work_item_type = %name, status = %e, next = "generic layout", "work-board: layout unavailable");
                        }
                    }
                }
                cache
                    .assets
                    .insert(name.clone(), (icon_svg.clone(), layout_json.clone()));
            }
            out.push(TypeRow {
                project: project.to_owned(),
                name,
                ref_name,
                color: t["color"].as_str().unwrap_or("").to_owned(),
                icon_svg,
                states_json: Value::Array(states).to_string(),
                layout_json,
            });
        }
        Ok(out)
    }
}
