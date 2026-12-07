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
    Choice, Control, Earlier, Lock, Parked, Space, Stored, Workspace, card, custom_id,
    default_workspace, earlier, hold, load, lock, parks, parse, prompt_line, resolve, save,
    save_workspace, start, take_parked, workspace,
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
    assert_eq!(lock(true, "anvil", false, true), None);
    assert_eq!(lock(false, "anvil", false, true), Some(Lock::ConfigOff));
    assert_eq!(lock(true, "anvil", true, true), Some(Lock::CardThread));
    assert_eq!(lock(true, "anvil", false, false), Some(Lock::ProfileOptOut));
    assert_eq!(lock(false, "claude", false, true), None);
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
    let e = earlier(&l.out, &l.sessions, ME).await;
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
    let e = earlier(&l.out, &l.sessions, ME).await;
    assert_eq!(e.threads, vec![(605, Workspace::Worktree)]);
    assert!(e.in_place().is_empty());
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
    let e = earlier(&l.out, &l.sessions, ME).await;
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
    let e = earlier(&l.out, &l.sessions, ME).await;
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
