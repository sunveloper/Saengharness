//! Thread settings card, phase 1 (docs/designs/thread-settings.md D1-D5): the store, the one
//! mode resolver, the card and its custom ids. The hold / Start / router flow lives in
//! `jobs.rs` (`thread_settings_*`), the two-renderer check in `backends.rs`. Phase 2 (P8, P10):
//! the workspace store and migration, the earlier-thread check over `thread_presence::listed`, the
//! Workspace select, the collision confirm and the per-turn workspace line.

use std::sync::Arc;

use bot::dispatch::TurnKind;
use bot::orchestrator::Mode;
use bot::out::ThreadInfo;
use bot::session::SessionStore;
use bot::thread_settings::{
    Choice, Control, Earlier, Lock, Parked, Press, Space, Stored, Workspace, card, card_refuses,
    custom_id, default_workspace, earlier, hold, load, lock, parks, parse, prompt_line, resolve,
    resolved_workspace, save, save_workspace, start, take_parked, workspace,
};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

use crate::fake::{self, Fake};

fn db() -> (rusqlite::Connection, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (conn, dir)
}

fn parked(prompt: &str) -> Parked {
    Parked {
        prompt: prompt.into(),
        message: Some(900),
        new_thread: true,
        card: Some(77),
    }
}

#[test]
fn thread_settings_resolver_table() {
    use Choice::{Direct, Orchestrator};
    let (o, d) = (Mode::Orchestrator, Mode::Direct);
    for (stored, enabled, backend, card, profile_ok, want) in [
        // None = today's resolver.
        (None, true, "anvil", false, true, o),
        (None, false, "anvil", false, true, d),
        (None, true, "claude", false, true, d),
        // Stored direct beats `[orchestrator] enabled = true`.
        (Some(Direct), true, "anvil", false, true, d),
        (Some(Direct), true, "anvil:glm53flash", false, true, d),
        // Stored orchestrator = today's resolver: the kill-switch, a card thread and an
        // opted-out profile still force Direct.
        (Some(Orchestrator), true, "anvil", false, true, o),
        (Some(Orchestrator), false, "anvil", false, true, d),
        (Some(Orchestrator), true, "anvil", true, true, d),
        (Some(Orchestrator), true, "anvil", false, false, d),
        (Some(Orchestrator), true, "claude", false, true, d),
    ] {
        assert_eq!(
            resolve(stored, enabled, backend, card, profile_ok),
            want,
            "{stored:?} {enabled} {backend} {card} {profile_ok}"
        );
    }
    assert_eq!(lock(true, "anvil", false, true, false), None);
    assert_eq!(
        lock(false, "anvil", false, true, false),
        Some(Lock::ConfigOff)
    );
    assert_eq!(
        lock(true, "anvil", true, true, false),
        Some(Lock::CardThread)
    );
    assert_eq!(
        lock(true, "anvil", false, false, false),
        Some(Lock::ProfileOptOut)
    );
    assert_eq!(lock(false, "claude", false, true, false), None);
    // ge-direct-format D3: a ge-web thread (its profile_ok is false) shows the GE reason.
    assert_eq!(lock(true, "anvil", false, false, true), Some(Lock::GeWeb));
    assert_eq!(lock(false, "claude", false, false, true), None);
}

#[test]
fn thread_settings_only_owner_turns_park() {
    assert!(parks(TurnKind::Owner));
    for kind in [
        TurnKind::Bot,
        TurnKind::GoalLoop,
        TurnKind::FeedbackAsk,
        TurnKind::Browser,
        TurnKind::PolicyResume,
    ] {
        assert!(!parks(kind), "{kind:?}");
    }
}

#[test]
fn thread_settings_store_saves_holds_starts_once_and_drops() {
    let (conn, _dir) = db();
    assert_eq!(load(&conn, 5), None);
    // A pick with no row: the thread never waited, so it counts as started.
    save(&conn, 5, Choice::Direct).unwrap();
    assert_eq!(
        load(&conn, 5),
        Some(Stored {
            mode: Some(Choice::Direct),
            started: true,
            parked: None,
            workspace: Workspace::Worktree,
            collisions_ok: false,
            return_branch: None,
            switch_note: None,
        })
    );

    hold(&conn, 6, &parked("hi"), Workspace::InPlace).unwrap();
    let s = load(&conn, 6).unwrap();
    assert!(!s.started);
    assert_eq!(s.mode, Some(Choice::Orchestrator));
    assert_eq!(s.parked, Some(parked("hi")));
    // A pick while waiting keeps the parked turn and the wait.
    save(&conn, 6, Choice::Direct).unwrap();
    let s = load(&conn, 6).unwrap();
    assert_eq!((s.mode, s.started), (Some(Choice::Direct), false));
    assert_eq!(s.parked, Some(parked("hi")));
    // Start hands the parked turn out once.
    assert_eq!(start(&conn, 6).unwrap(), Some(parked("hi")));
    assert_eq!(start(&conn, 6).unwrap(), None);
    let s = load(&conn, 6).unwrap();
    assert_eq!(
        (s.mode, s.started, s.parked),
        (Some(Choice::Direct), true, None)
    );

    // `!kill` drops the parked turn; the thread stays not started.
    hold(&conn, 7, &parked("x"), Workspace::InPlace).unwrap();
    assert_eq!(take_parked(&conn, 7).unwrap(), Some(parked("x")));
    assert_eq!(take_parked(&conn, 7).unwrap(), None);
    let s = load(&conn, 7).unwrap();
    assert_eq!((s.started, s.parked), (false, None));
    assert_eq!(start(&conn, 7).unwrap(), None);
}

#[test]
fn thread_settings_unknown_mode_text_reads_the_default() {
    let (conn, _dir) = db();
    conn.execute(
        "INSERT INTO thread_settings (channel, mode, started) VALUES (9, 'weird', 1)",
        [],
    )
    .unwrap();
    let s = load(&conn, 9).unwrap();
    assert_eq!(s.mode, None);
    assert_eq!(
        resolve(s.mode, true, "anvil", false, true),
        Mode::Orchestrator
    );
}

#[test]
fn thread_settings_custom_ids_round_trip_and_refuse_junk() {
    for control in [
        Control::Mode,
        Control::Workspace,
        Control::Start,
        Control::Confirm,
    ] {
        let id = custom_id(control, 42);
        assert!(id.starts_with("saengharness:tset:"), "{id}");
        assert_eq!(parse(&id), Some((control, 42)));
    }
    for bad in [
        "saengharness:tset:ws:42",
        "saengharness:tset:confirm:0",
        "saengharness:tset:start:0",
        "saengharness:tset:start:x",
        "saengharness:tset:start",
        "saengharness:emails:start:42",
    ] {
        assert_eq!(parse(bad), None, "{bad}");
    }
    assert_eq!(Choice::parse("direct"), Some(Choice::Direct));
    assert_eq!(Choice::parse("Direct"), None);
}

fn select_at(m: &bot::out::Message, row: usize) -> (bool, Vec<(String, bool)>) {
    let Component::ActionRow(r) = &m.components[row] else {
        panic!("row")
    };
    let Component::SelectMenu(s) = &r.components[0] else {
        panic!("select")
    };
    let opts = s
        .options
        .clone()
        .unwrap()
        .into_iter()
        .map(|o| (o.value, o.default))
        .collect();
    (s.disabled, opts)
}

/// (custom id, disabled) of the card's last-row button.
fn go_button(m: &bot::out::Message) -> (String, bool) {
    let Component::ActionRow(r) = m.components.last().unwrap() else {
        panic!("row")
    };
    let Component::Button(b) = &r.components[0] else {
        panic!("button")
    };
    (b.custom_id.clone().unwrap(), b.disabled)
}

fn select_and_button(m: &bot::out::Message) -> (bool, Vec<(String, bool)>, bool) {
    let (locked, opts) = select_at(m, 0);
    (locked, opts, go_button(m).1)
}

fn space(w: Workspace) -> Space {
    Space::new(w, Earlier::default(), false, None)
}

#[test]
fn thread_settings_card_shows_the_resolved_mode_and_greys_a_lock() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let m = card(
        42,
        Mode::Orchestrator,
        None,
        false,
        None,
        &space(Workspace::InPlace),
    );
    let (locked, opts, start_off) = select_and_button(&m);
    assert!(!locked && !start_off);
    assert_eq!(
        opts,
        [("orchestrator".into(), true), ("direct".into(), false)]
    );
    assert!(
        m.embeds[0]
            .description
            .as_deref()
            .unwrap()
            .contains("🎼 Mode: **Orchestrator**")
    );

    let m = card(
        42,
        Mode::Direct,
        Some(Lock::ProfileOptOut),
        true,
        None,
        &space(Workspace::Worktree),
    );
    let (locked, opts, start_off) = select_and_button(&m);
    assert!(locked && start_off);
    assert_eq!(
        opts,
        [("orchestrator".into(), false), ("direct".into(), true)]
    );
    let text = m.embeds[0].description.clone().unwrap();
    assert!(text.contains("orchestrator = false"), "{text}");
    assert!(text.contains("Started"), "{text}");
    // The Workspace select stays enabled while the Mode select is locked.
    assert_eq!(
        select_at(&m, 1),
        (
            false,
            vec![("in_place".into(), false), ("worktree".into(), true)]
        )
    );
}

// ---- card threads (`!work`, kanban): always Direct and in place ----

fn store() -> (SessionStore, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (SessionStore::new(dir.path(), "anvil", conn), dir)
}

/// A card thread resolves in place with no row and over a stored `worktree` row, and Direct over
/// a stored `orchestrator` pick; a plain thread keeps its stored row and the no-row `worktree`.
#[test]
fn thread_settings_card_thread_resolves_direct_and_in_place() {
    let (sessions, _dir) = store();
    sessions.set_card(7);
    assert_eq!(resolved_workspace(&sessions, 7, false), Workspace::InPlace);
    sessions
        .with_db(|c| save_workspace(c, 7, Workspace::Worktree, false))
        .unwrap();
    sessions
        .with_db(|c| save(c, 7, Choice::Orchestrator))
        .unwrap();
    assert_eq!(resolved_workspace(&sessions, 7, false), Workspace::InPlace);
    let stored = sessions.with_db(|c| load(c, 7)).unwrap().mode;
    assert_eq!(resolve(stored, true, "anvil", true, true), Mode::Direct);
    assert_eq!(
        lock(true, "anvil", true, true, false),
        Some(Lock::CardThread)
    );

    // A non-card thread: unchanged.
    assert_eq!(resolved_workspace(&sessions, 8, false), Workspace::Worktree);
    sessions
        .with_db(|c| save_workspace(c, 8, Workspace::InPlace, false))
        .unwrap();
    assert_eq!(resolved_workspace(&sessions, 8, false), Workspace::InPlace);
    sessions
        .with_db(|c| save_workspace(c, 8, Workspace::Worktree, false))
        .unwrap();
    assert_eq!(resolved_workspace(&sessions, 8, false), Workspace::Worktree);
}

/// ge-direct-format D1-D3: a ge-web thread with stored `orchestrator` + `worktree` resolves
/// Direct and in place; its card greys both selects with the GE reason, and the prompt line is
/// the in-place one.
#[test]
fn thread_settings_ge_web_thread_resolves_direct_and_in_place() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (sessions, _dir) = store();
    sessions
        .with_db(|c| save_workspace(c, 9, Workspace::Worktree, false))
        .unwrap();
    sessions
        .with_db(|c| save(c, 9, Choice::Orchestrator))
        .unwrap();
    let ws = resolved_workspace(&sessions, 9, true);
    assert_eq!(ws, Workspace::InPlace);
    // `Backends::mode_inputs` hands profile_ok = false for a ge-web thread.
    let stored = sessions.with_db(|c| load(c, 9)).unwrap().mode;
    assert_eq!(resolve(stored, true, "anvil", false, false), Mode::Direct);
    let lk = lock(true, "anvil", false, false, true);
    assert_eq!(lk, Some(Lock::GeWeb));
    let e = Earlier {
        threads: vec![(602, Workspace::InPlace)],
        failed: false,
    };
    let space = Space::new(ws, e, false, None).locked_by(Lock::GeWeb);
    assert!(!space.confirm);
    let m = card(9, Mode::Direct, lk, true, None, &space);
    assert!(select_at(&m, 0).0, "mode select greyed");
    assert_eq!(
        select_at(&m, 1),
        (
            true,
            vec![("in_place".into(), true), ("worktree".into(), false)]
        )
    );
    let text = m.embeds[0].description.clone().unwrap();
    assert!(
        text.contains("Gemini Enterprise (aipass): Direct + In-place only"),
        "{text}"
    );
    assert!(text.contains("Workspace: **In-place**"), "{text}");
    assert!(prompt_line(ws, None, &[]).is_some());
    // The same thread off the ge-web route keeps its stored worktree.
    assert_eq!(resolved_workspace(&sessions, 9, false), Workspace::Worktree);
}

/// A card thread refuses a Mode pick, a Workspace pick and the confirm; Start and `!settings`
/// pass; a plain thread refuses nothing.
#[test]
fn thread_settings_card_thread_refuses_switches() {
    for press in [
        Press::Pick(Choice::Orchestrator),
        Press::Workspace(Workspace::Worktree),
        Press::Confirm,
    ] {
        assert!(card_refuses(true, Some(press)), "{press:?}");
        assert!(!card_refuses(false, Some(press)), "{press:?}");
    }
    assert!(!card_refuses(true, Some(Press::Start)));
    assert!(!card_refuses(true, None));
}

/// Two renderers agree for a card thread with a stored `worktree` row: the card shows In-place
/// with both selects greyed and both reasons, and the prompt line is the in-place one.
#[test]
fn thread_settings_card_thread_card_and_prompt_line_agree() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (sessions, _dir) = store();
    sessions.set_card(7);
    sessions
        .with_db(|c| save_workspace(c, 7, Workspace::Worktree, false))
        .unwrap();
    let ws = resolved_workspace(&sessions, 7, false);
    let e = Earlier {
        threads: vec![(602, Workspace::InPlace)],
        failed: false,
    };
    let locked = Space::new(ws, e, false, None).card_locked();
    assert!(
        !locked.confirm,
        "a card thread never asks the collision confirm"
    );
    let m = card(7, Mode::Direct, Some(Lock::CardThread), true, None, &locked);
    assert_eq!(
        select_at(&m, 0),
        (
            true,
            vec![("orchestrator".into(), false), ("direct".into(), true)]
        )
    );
    assert_eq!(
        select_at(&m, 1),
        (
            true,
            vec![("in_place".into(), true), ("worktree".into(), false)]
        )
    );
    let text = m.embeds[0].description.clone().unwrap();
    assert!(text.contains("A card thread always runs Direct"), "{text}");
    assert!(
        text.contains("A card thread always works in place"),
        "{text}"
    );
    assert!(text.contains("Workspace: **In-place**"), "{text}");
    let line = prompt_line(ws, None, &[]).expect("the prompt line agrees: in place");
    assert!(line.contains("in-place"), "{line}");

    // A plain thread's Workspace select stays enabled.
    let m = card(
        8,
        Mode::Direct,
        None,
        true,
        None,
        &space(Workspace::Worktree),
    );
    assert!(!select_at(&m, 1).0);
}

// ---- phase 2: workspace (P8, P10) ----

/// P10: the migration step turns every phase-1 row into `worktree` (their behaviour stays) and
/// adds `collisions_ok = 0`; a database migrated afresh has the step too.
#[test]
fn thread_settings_phase_1_rows_migrate_to_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    let steps = bot::MIGRATIONS.steps;
    let at = steps
        .iter()
        .position(|s| *s == bot::thread_settings::WORKSPACE_SCHEMA)
        .expect("workspace step shipped");
    let phase1 = common::store::Migrations {
        crate_name: bot::MIGRATIONS.crate_name,
        steps: &steps[..at],
    };
    {
        let conn = common::store::open(&path, &[phase1]).unwrap();
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started) VALUES (5, 'direct', 1), (6, 'orchestrator', 0)",
            [],
        )
        .unwrap();
    }
    let conn = common::store::open(&path, &[bot::MIGRATIONS]).unwrap();
    for id in [5, 6] {
        let s = load(&conn, id).unwrap();
        assert_eq!((s.workspace, s.collisions_ok), (Workspace::Worktree, false));
        assert_eq!(workspace(&conn, id), Workspace::Worktree);
    }
    assert_eq!(load(&conn, 5).unwrap().mode, Some(Choice::Direct));
    // A thread with no row reads worktree (today's flow).
    assert_eq!(workspace(&conn, 99), Workspace::Worktree);
}

/// P10: the store keeps the workspace pick; the confirm stores `collisions_ok`, a later plain
/// pick never clears it; `hold` names a new row's workspace and keeps an existing row's.
#[test]
fn thread_settings_workspace_store_and_confirm() {
    let (conn, _dir) = db();
    hold(&conn, 8, &parked("p"), Workspace::InPlace).unwrap();
    assert_eq!(workspace(&conn, 8), Workspace::InPlace);
    save_workspace(&conn, 8, Workspace::Worktree, false).unwrap();
    hold(&conn, 8, &parked("p2"), Workspace::InPlace).unwrap();
    let s = load(&conn, 8).unwrap();
    assert_eq!(
        (s.workspace, s.collisions_ok, s.started),
        (Workspace::Worktree, false, false)
    );
    save_workspace(&conn, 8, Workspace::InPlace, true).unwrap();
    save_workspace(&conn, 8, Workspace::InPlace, false).unwrap();
    let s = load(&conn, 8).unwrap();
    assert_eq!((s.workspace, s.collisions_ok), (Workspace::InPlace, true));
    // A pick with no row counts as started.
    save_workspace(&conn, 9, Workspace::InPlace, false).unwrap();
    assert!(load(&conn, 9).unwrap().started);
    assert_eq!(Workspace::parse("in_place"), Some(Workspace::InPlace));
    assert_eq!(Workspace::parse("In-place"), None);
}

const PARENT: u64 = 500;
const ME: u64 = 601;

struct Listing {
    out: bot::out::Out,
    fake: Arc<Fake>,
    sessions: SessionStore,
    repo: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

/// A thread [`ME`] under [`PARENT`] bound to a repo; Discord lists `listed` under the parent.
fn listing(listed: &[u64]) -> Listing {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = SessionStore::new(dir.path(), "anvil", conn);
    sessions.save_pending_repo(ME, &repo.to_string_lossy());
    let fake = Fake::new();
    {
        let mut state = fake.lock();
        state.thread_parents.insert(ME, PARENT);
        let threads = listed
            .iter()
            .map(|id| ThreadInfo {
                id: Id::new(*id),
                last_message: None,
            })
            .collect();
        state.threads.insert(PARENT, Ok(threads));
    }
    Listing {
        out: fake::out(&fake),
        fake,
        sessions,
        repo,
        _dir: dir,
    }
}

impl Listing {
    /// Binds `thread` to this repo (same canonical path, spelled with a trailing separator).
    fn bind(&self, thread: u64, ws: Option<Workspace>) {
        self.sessions
            .save_pending_repo(thread, &format!("{}/", self.repo.display()));
        if let Some(ws) = ws {
            self.sessions
                .with_db(|c| save_workspace(c, thread, ws, false))
                .unwrap();
        }
    }
}

/// P8: a listed thread of the same repo with an in-place row makes `worktree` the default and
/// counts as in place; a listed thread of another repo or with no repo row never counts; this
/// thread itself never counts.
#[tokio::test]
async fn thread_settings_listed_in_place_thread_defaults_to_worktree() {
    let l = listing(&[ME, 602, 603, 604]);
    l.bind(602, Some(Workspace::InPlace));
    l.sessions.save_pending_repo(603, "C:/elsewhere/other-repo");
    // 604: listed, no row at all.
    let e = earlier(&l.out, &l.sessions, ME, &|_| false).await;
    assert_eq!(e.threads, vec![(602, Workspace::InPlace)]);
    assert!(!e.failed);
    assert_eq!(e.in_place(), vec![602]);
    assert_eq!(
        default_workspace(Workspace::InPlace, &e),
        Workspace::Worktree
    );
    // A worktree earlier thread still makes worktree the default, but is not in place.
    let l = listing(&[ME, 605]);
    l.bind(605, None);
    let e = earlier(&l.out, &l.sessions, ME, &|_| false).await;
    assert_eq!(e.threads, vec![(605, Workspace::Worktree)]);
    assert!(e.in_place().is_empty());
    // ge-direct-format D2: the same thread on the ge-web route counts as in place.
    let e = earlier(&l.out, &l.sessions, ME, &|id| id == 605).await;
    assert_eq!(e.in_place(), vec![605]);
    assert_eq!(
        default_workspace(Workspace::InPlace, &e),
        Workspace::Worktree
    );
}

/// P8: Discord is the only source of existence: a thread the DB binds to the repo but Discord
/// does not list never counts, so the default stays the config's in-place.
#[tokio::test]
async fn thread_settings_thread_missing_from_listing_is_not_counted() {
    let l = listing(&[ME]);
    l.bind(700, Some(Workspace::InPlace));
    let e = earlier(&l.out, &l.sessions, ME, &|_| false).await;
    assert_eq!(e, Earlier::default());
    assert_eq!(
        default_workspace(Workspace::InPlace, &e),
        Workspace::InPlace
    );
}

/// P8: a failed listing is treated as none (default in-place) and the card says the check failed.
#[tokio::test]
async fn thread_settings_listing_failure_defaults_in_place_with_a_note() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let l = listing(&[]);
    l.bind(602, Some(Workspace::InPlace));
    l.fake.lock().threads.insert(PARENT, Err(fake::http(500)));
    let e = earlier(&l.out, &l.sessions, ME, &|_| false).await;
    assert!(e.failed && e.threads.is_empty(), "{e:?}");
    let ws = default_workspace(Workspace::InPlace, &e);
    assert_eq!(ws, Workspace::InPlace);
    let m = card(
        ME,
        Mode::Orchestrator,
        None,
        false,
        None,
        &Space::new(ws, e, false, None),
    );
    let text = m.embeds[0].description.clone().unwrap();
    assert!(
        text.contains("Could not check other threads of this repo"),
        "{text}"
    );
    assert_eq!(go_button(&m).0, custom_id(Control::Start, ME));
}

/// P8: in-place beside an in-place earlier thread swaps Start for the collision confirm and the
/// card names the earlier threads; once confirmed (or for a worktree pick) Start is back; on main
/// the card warns.
#[test]
fn thread_settings_card_confirm_swaps_start_and_names_earlier_threads() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let e = Earlier {
        threads: vec![(602, Workspace::InPlace), (603, Workspace::Worktree)],
        failed: false,
    };
    let m = card(
        ME,
        Mode::Orchestrator,
        None,
        false,
        None,
        &Space::new(Workspace::InPlace, e.clone(), false, Some("main")),
    );
    assert_eq!(go_button(&m), (custom_id(Control::Confirm, ME), false));
    let text = m.embeds[0].description.clone().unwrap();
    assert!(
        text.contains("Earlier thread(s) of this repo: <#602> <#603>"),
        "{text}"
    );
    assert!(text.contains("In-place on `main`"), "{text}");
    let json = serde_json::to_string(&m.components).unwrap();
    assert!(json.contains("Allow code collisions and start"), "{json}");
    for (ws, ok) in [(Workspace::InPlace, true), (Workspace::Worktree, false)] {
        let m = card(
            ME,
            Mode::Orchestrator,
            None,
            false,
            None,
            &Space::new(ws, e.clone(), ok, Some("dev")),
        );
        assert_eq!(go_button(&m).0, custom_id(Control::Start, ME), "{ws:?}");
        let text = m.embeds[0].description.clone().unwrap();
        assert!(!text.contains("on `main`"), "{text}");
    }
}

/// P5: the per-turn line in place (English, no `t!`), with the shared-thread sentence only when
/// other in-place threads of the repo exist; none in a worktree thread.
#[test]
fn thread_settings_prompt_line_in_place_only() {
    assert_eq!(prompt_line(Workspace::Worktree, Some("main"), &[1]), None);
    assert_eq!(
        prompt_line(Workspace::InPlace, Some("main"), &[]).unwrap(),
        "[Workspace: in-place on branch main. One editing sub-agent at a time, no cwd, no worktree, no merge_branch/merge_main. Edit here first. Before you commit, follow this repo's branch rules and hooks: if they forbid commits on main, create the branch they require (git switch -c <name>) and merge it the way they require.]"
    );
    let shared = prompt_line(Workspace::InPlace, Some("dev"), &[602, 603]).unwrap();
    assert!(
        shared.ends_with("Shared with thread(s) 602, 603. Other threads may edit this checkout: run git status before editing, never revert or commit changes you did not make, stage only your own paths.]"),
        "{shared}"
    );
    assert!(shared.is_ascii());
}

/// D1 (repo-branch-rules): on `main`/`master` the in-place line tells the LLM to follow the
/// repo's branch rules and hooks before committing; a work branch or an unknown branch gets none.
#[test]
fn thread_settings_prompt_line_names_the_repo_branch_rule_on_main_only() {
    for b in ["main", "master"] {
        let line = prompt_line(Workspace::InPlace, Some(b), &[602]).unwrap();
        let want = format!(
            " Edit here first. Before you commit, follow this repo's branch rules and hooks: if they forbid commits on {b}, create the branch they require (git switch -c <name>) and merge it the way they require.]"
        );
        assert!(line.ends_with(&want), "{line}");
    }
    for b in [Some("feature/x"), Some("2026-12-07-101010"), None] {
        let line = prompt_line(Workspace::InPlace, b, &[]).unwrap();
        assert!(!line.contains("branch rules"), "{line}");
    }
}

// ---- workspace switch (docs/designs/workspace-switch.md D1-D4) ----

#[test]
fn thread_settings_ensure_row_creates_once_and_never_overwrites() {
    let (conn, _dir) = db();
    assert!(bot::thread_settings::ensure_row(&conn, 20, Workspace::InPlace).unwrap());
    let s = load(&conn, 20).unwrap();
    assert_eq!(
        (s.workspace, s.started, s.parked),
        (Workspace::InPlace, true, None)
    );
    assert!(!bot::thread_settings::ensure_row(&conn, 20, Workspace::Worktree).unwrap());
    assert_eq!(workspace(&conn, 20), Workspace::InPlace);
    assert!(bot::thread_settings::ensure_row(&conn, 21, Workspace::Worktree).unwrap());
    assert_eq!(workspace(&conn, 21), Workspace::Worktree);
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct Repo {
    repo: std::path::PathBuf,
    session: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

/// A temp repo on `main` with one commit and a `feature` branch checked out.
fn repo_on_feature() -> Repo {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let session = dir.path().join("session");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-m", "init"]);
    git(&repo, &["switch", "-c", "feature"]);
    Repo {
        repo,
        session,
        _dir: dir,
    }
}

fn branch(r: &Repo) -> String {
    git(&r.repo, &["rev-parse", "--abbrev-ref", "HEAD"])
}

#[test]
fn thread_settings_switch_refuses_dirty_checkout() {
    use bot::thread_settings::{Note, switch_checkout};
    let r = repo_on_feature();
    std::fs::write(r.repo.join("a.txt"), "changed").unwrap();
    let got = switch_checkout(&r.repo, &r.session, Workspace::Worktree, None, &[]);
    assert_eq!(got, Err(Note::Dirty));
    assert_eq!(branch(&r), "feature");
}

/// To in-place never refuses: a dirty checkout is handed to the LLM and the return branch is not
/// restored (nothing destructive).
#[test]
fn thread_settings_switch_to_in_place_hands_a_dirty_checkout_to_the_llm() {
    use bot::thread_settings::switch_checkout;
    let r = repo_on_feature();
    std::fs::write(r.repo.join("a.txt"), "changed").unwrap();
    let got = switch_checkout(&r.repo, &r.session, Workspace::InPlace, Some("main"), &[]).unwrap();
    assert_eq!(got.return_branch, None);
    let all = got.leftovers.join("\n");
    assert!(all.contains("uncommitted"), "{all}");
    assert!(all.contains("branch main"), "{all}");
    assert_eq!(branch(&r), "feature");
    assert_eq!(
        std::fs::read_to_string(r.repo.join("a.txt")).unwrap(),
        "changed"
    );
}

/// A3: an in-place thread's orchestrator turn runs in the repo, never in the integration
/// worktree an open task still records; a worktree thread keeps it.
#[test]
fn thread_settings_in_place_turn_cwd_ignores_the_task_worktree() {
    use bot::orchestrator::phase::{on_owner_turn_at, state, work_cwd};
    let r = repo_on_feature();
    git(&r.repo, &["switch", "main"]);
    on_owner_turn_at(&r.session, "task", Some(&r.repo), Workspace::Worktree);
    let task = state(&r.session).unwrap();
    assert!(!task.work_dir.is_empty());
    assert_eq!(
        work_cwd(&r.session, Workspace::Worktree),
        Some(task.work_dir.clone())
    );
    assert_eq!(work_cwd(&r.session, Workspace::InPlace), None);
}

#[test]
fn thread_settings_switch_round_trip_remembers_and_restores_the_branch() {
    use bot::thread_settings::switch_checkout;
    let r = repo_on_feature();
    let back = switch_checkout(&r.repo, &r.session, Workspace::Worktree, None, &[]).unwrap();
    assert_eq!(back.return_branch.as_deref(), Some("feature"));
    assert_eq!(branch(&r), "main");
    let none = switch_checkout(
        &r.repo,
        &r.session,
        Workspace::InPlace,
        Some("feature"),
        &[],
    )
    .unwrap();
    assert_eq!(none, Default::default());
    assert_eq!(branch(&r), "feature");
}

#[test]
fn thread_settings_switch_shared_in_place_thread_needs_the_checkout_on_main() {
    use bot::thread_settings::{Note, switch_checkout};
    let r = repo_on_feature();
    let got = switch_checkout(&r.repo, &r.session, Workspace::Worktree, None, &[77]);
    assert_eq!(got, Err(Note::SharedOffMain { threads: vec![77] }));
    assert_eq!(branch(&r), "feature");
    git(&r.repo, &["switch", "main"]);
    assert_eq!(
        switch_checkout(&r.repo, &r.session, Workspace::Worktree, None, &[77]),
        Ok(Default::default())
    );
    assert_eq!(branch(&r), "main");
    // To in-place off main beside a shared thread: switched, the branch left alone, reported.
    git(&r.repo, &["switch", "feature"]);
    let got =
        switch_checkout(&r.repo, &r.session, Workspace::InPlace, Some("main"), &[77]).unwrap();
    assert!(got.leftovers.join("\n").contains("77"), "{got:?}");
    assert_eq!(branch(&r), "feature");
}

/// Worktree -> in-place: an empty integration worktree is removed and the branch restored; one
/// with a commit not in main is kept and handed to the LLM (the switch still succeeds).
#[test]
fn thread_settings_switch_back_removes_empty_integration_and_hands_one_with_work() {
    use bot::thread_settings::switch_checkout;
    let r = repo_on_feature();
    git(&r.repo, &["switch", "main"]);
    bot::orchestrator::phase::on_owner_turn_at(
        &r.session,
        "task",
        Some(&r.repo),
        Workspace::Worktree,
    );
    let task = bot::orchestrator::phase::state(&r.session).unwrap();
    assert!(!task.work_dir.is_empty(), "integration worktree made");
    let wt = std::path::PathBuf::from(&task.work_dir);
    std::fs::write(wt.join("b.txt"), "b").unwrap();
    git(&wt, &["add", "b.txt"]);
    git(&wt, &["commit", "-m", "work"]);
    let got = switch_checkout(
        &r.repo,
        &r.session,
        Workspace::InPlace,
        Some("feature"),
        &[],
    )
    .unwrap();
    let all = got.leftovers.join("\n");
    assert!(
        all.contains(&task.work_dir) && all.contains(&task.work_branch),
        "{all}"
    );
    assert!(all.contains("still holds work"), "{all}");
    assert!(wt.is_dir(), "a worktree with work is never removed");
    assert_eq!(branch(&r), "feature", "clean, not shared: restored");
    // Drop the work: an empty integration worktree goes away.
    git(&wt, &["reset", "--hard", "main"]);
    switch_checkout(
        &r.repo,
        &r.session,
        Workspace::InPlace,
        Some("feature"),
        &[],
    )
    .unwrap();
    assert!(!wt.is_dir(), "empty integration worktree removed");
    assert_eq!(branch(&r), "feature");
}

#[test]
fn thread_settings_mode_note_is_taken_once_and_line_names_the_task() {
    use bot::thread_settings::{mode_line, save_mode_note, take_mode_note};
    let (conn, _dir) = db();
    assert_eq!(take_mode_note(&conn, 31), None);
    save(&conn, 31, Choice::Direct).unwrap();
    save_mode_note(&conn, 31, Mode::Direct).unwrap();
    assert_eq!(take_mode_note(&conn, 31), Some(Mode::Direct));
    assert_eq!(take_mode_note(&conn, 31), None);
    let open = mode_line(Mode::Direct, "/r", Some(("implementing", "/r-wt/b", "b")));
    assert_eq!(
        open,
        "[Mode switched: orchestrator -> direct. An orchestrator task is open (phase implementing, integration worktree /r-wt/b on branch b): you now work alone in /r; bring any work from that worktree in yourself, or switch back to Orchestrator to finish the task.]"
    );
    let back = mode_line(Mode::Orchestrator, "/r", Some(("intake", "", "")));
    assert!(
        back.starts_with(
            "[Mode switched: direct -> orchestrator. An orchestrator task is open (phase intake)"
        ),
        "{back}"
    );
    assert_eq!(
        mode_line(Mode::Direct, "/r", None),
        "[Mode switched: orchestrator -> direct. You now work alone in /r.]"
    );
    assert!(mode_line(Mode::Orchestrator, "/r", None).contains("starts a new task"));
}

#[test]
fn thread_settings_switch_note_is_taken_once_and_line_names_the_places() {
    use bot::thread_settings::{save_switch, switch_line, take_switch_note};
    let (conn, _dir) = db();
    save_switch(&conn, 30, Workspace::Worktree, false, Some("feature"), &[]).unwrap();
    let s = load(&conn, 30).unwrap();
    assert_eq!(
        (s.workspace, s.return_branch.as_deref(), s.switch_note),
        (
            Workspace::Worktree,
            Some("feature"),
            Some(Workspace::Worktree)
        )
    );
    assert_eq!(
        take_switch_note(&conn, 30),
        Some((Workspace::Worktree, vec![]))
    );
    assert_eq!(take_switch_note(&conn, 30), None);
    // Leftovers ride in the same one-shot note (newlines inside one are flattened).
    let left = vec!["fix a\nnow".to_owned(), "fix b".to_owned()];
    save_switch(&conn, 30, Workspace::InPlace, false, None, &left).unwrap();
    assert_eq!(
        load(&conn, 30).unwrap().switch_note,
        Some(Workspace::InPlace)
    );
    let (to, got) = take_switch_note(&conn, 30).unwrap();
    assert_eq!(
        (to, got.clone()),
        (
            Workspace::InPlace,
            vec!["fix a now".to_owned(), "fix b".to_owned()]
        )
    );
    let l = switch_line(Workspace::InPlace, "/r", None, None, &got);
    assert!(
        l.contains("Resolve these leftovers yourself: fix a now; fix b."),
        "{l}"
    );
    let w = switch_line(
        Workspace::Worktree,
        "/r",
        Some("main"),
        Some(("/r-wt/b", "b")),
        &[],
    );
    assert!(
        w.contains("in-place -> worktree") && w.contains("/r-wt/b") && w.contains("branch b"),
        "{w}"
    );
    let i = switch_line(Workspace::InPlace, "/r", Some("feature"), None, &[]);
    assert!(
        i.contains("worktree -> in-place") && i.contains("/r on branch feature"),
        "{i}"
    );
}
