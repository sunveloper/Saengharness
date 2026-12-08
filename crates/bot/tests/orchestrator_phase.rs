//! O.M7c (ROADMAP M7, §State machines; docs/orchestrator.md#phase): the orchestrator thread's
//! task phase in `orchestrator/turn.json`, moved by the owner's message, a design gate the turn
//! opens and the owner's answer to it (kind `orchestrator_design`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use bot::gate::GateStore;
use bot::gate_card::{self, Pressed};
use bot::orchestrator::phase::{self, DESIGN_GATE_KIND, Phase};
use bot::session::SessionStore;
use common::orchestrator_turn::Task;

const CH: u64 = 7700;
const KEY: &str = "github.com/sunveloper/example";
const SKILL: &str = include_str!("../../../assets/skills/role-orchestrator/SKILL.md");

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(dir: &Path) -> (PathBuf, String) {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    (repo, head)
}

/// Settings whose only set key is `ORCHESTRATOR_MAIN_ONLY_REPOS` (the env layer).
fn main_only_settings(entries: &str) -> common::config::Settings {
    let dir = tempfile::tempdir().unwrap();
    let value = entries.to_owned();
    common::config::load(&dir.path().join("config.toml"), move |key: &str| {
        (key == "ORCHESTRATOR_MAIN_ONLY_REPOS").then(|| value.clone())
    })
    .unwrap()
}

/// D1 (docs/designs/main-only-repos.md): the ONE resolver both the turn env and `add_repo` read —
/// a canonical root path, else a case-blind origin substring; an empty list marks nothing.
#[test]
fn main_only_resolves_a_root_path_or_an_origin_substring() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/Example.git",
        ],
    );
    let root = repo.display().to_string();
    assert!(!phase::main_only(&repo, &main_only_settings("")));
    assert!(!phase::main_only(
        &repo,
        &main_only_settings("github.com/sunveloper/other")
    ));
    assert!(phase::main_only(&repo, &main_only_settings(&root)));
    assert!(phase::main_only(
        &repo,
        &main_only_settings(&format!(" , {root}/ ,"))
    ));
    // The origin substring is case-blind; empty entries are ignored.
    assert!(phase::main_only(
        &repo,
        &main_only_settings("SUNVELOPER/EXAMPLE")
    ));
    assert!(!phase::main_only(&repo, &main_only_settings(" , ")));
}

/// D1: the turn env carries the resolved flag and the raw entries newline-joined (`add_repo`
/// refuses a main-only extra checkout); an unmarked or missing repo reads `0`.
#[test]
fn the_turn_env_carries_the_main_only_flag_and_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    let dir = tmp.path().join("session");
    let env_of = |settings: &common::config::Settings, repo: Option<&Path>| {
        bot::harness::orchestrator_env(
            settings,
            &dir,
            repo,
            bot::thread_settings::Workspace::Worktree,
        )
        .into_iter()
        .filter(|(k, _)| {
            k == bot::harness::ORCH_MAIN_ONLY_ENV || k == bot::harness::ORCH_MAIN_ONLY_REPOS_ENV
        })
        .collect::<Vec<_>>()
    };
    let root = repo.display().to_string();
    let unmarked = main_only_settings("");
    assert_eq!(
        env_of(&unmarked, Some(&repo)),
        vec![
            (
                bot::harness::ORCH_MAIN_ONLY_ENV.to_string(),
                "0".to_string()
            ),
            (
                bot::harness::ORCH_MAIN_ONLY_REPOS_ENV.to_string(),
                String::new()
            ),
        ]
    );
    assert_eq!(env_of(&unmarked, None)[0].1, "0");
    let marked = main_only_settings(&format!("{root},github.com/sunveloper/other"));
    assert_eq!(env_of(&marked, Some(&repo))[0].1, "1", "a marked repo");
    assert_eq!(
        env_of(&marked, Some(&repo))[1].1,
        format!("{root}\ngithub.com/sunveloper/other"),
        "the raw entries, one per line"
    );
}

/// The gate line the role skill teaches, with `<name>` filled in.
fn skill_gate_line(name: &str) -> String {
    let line = SKILL
        .lines()
        .find(|l| l.contains(bot::gate::MARKER) && l.contains("\"orchestrator_design\""))
        .expect("role-orchestrator teaches a gate line");
    let at = line.find(bot::gate::MARKER).unwrap();
    line[at..].trim_end_matches('`').replace("<name>", name)
}

#[test]
fn phase_names_round_trip_and_only_the_orchestrator_design_kind_is_answered() {
    for p in [
        Phase::Idle,
        Phase::Intake,
        Phase::Design,
        Phase::Implementing,
        Phase::Handover,
    ] {
        assert_eq!(Phase::parse(p.as_str()), Some(p));
    }
    assert_eq!(Phase::parse(""), Some(Phase::Idle));
    assert_eq!(Phase::parse(" design "), Some(Phase::Design));
    assert_eq!(Phase::parse("implement"), None);
    assert_eq!(DESIGN_GATE_KIND, "orchestrator_design");
    assert!(phase::is_design_kind("orchestrator_design"));
    for other in [
        "",
        "budget",
        bot::orchestrator::GATE_KIND,
        "design",
        "lead_design",
    ] {
        assert!(!phase::is_design_kind(other), "{other}");
    }
}

#[test]
fn the_owner_message_opens_a_task_and_a_design_gate_parks_it() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(phase::state(s), None);
    assert_eq!(
        phase::on_owner_turn(s, "\n  add a login page  \nwith a form"),
        Some(Phase::Intake)
    );
    let task = phase::state(s).unwrap();
    assert_eq!(task.title, "add a login page");
    assert_eq!(task.phase, "intake");
    // A second owner message while the task runs keeps it.
    assert_eq!(phase::on_owner_turn(s, "also a logout"), None);
    assert_eq!(phase::state(s).unwrap().title, "add a login page");
    assert_eq!(
        phase::on_design_gate(s, "approve design docs/designs/login.md?"),
        Some(Phase::Design)
    );
    let task = phase::state(s).unwrap();
    assert_eq!(
        (task.phase.as_str(), task.design_doc.as_str()),
        ("design", "docs/designs/login.md")
    );
    assert_eq!(phase::on_owner_turn(s, "feedback on the draft"), None);
    assert_eq!(phase::state(s).unwrap().phase, "design");
    // The title is capped.
    let long = "x".repeat(500);
    let other = tmp.path().join("other");
    phase::on_owner_turn(&other, &long);
    assert_eq!(phase::state(&other).unwrap().title.chars().count(), 120);
}

/// The verify of TODO O.M7c: a button press and a typed reply both reach the hook through
/// `GateStore::resolve`; revise keeps `design`, approve flips to `implementing` with the doc and
/// `base_sha` = HEAD; a strike card, a
/// thread without a task and a second approve leave the phase alone.
#[test]
fn the_design_gate_answer_flips_the_phase_through_the_gate_store() {
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "anvil", db()));
    let gates = GateStore::new(db());
    phase::attach(&gates, sessions.clone());
    let (repo, head) = repo(tmp.path());
    sessions.save_pending_repo(CH, &repo.to_string_lossy());
    let dir = sessions.dir(CH);
    phase::on_owner_turn(&dir, "add a login page");

    let reply = format!("draft ready\n{}", skill_gate_line("login"));
    let (text, gate) = gates.apply_markers(&reply, KEY, CH);
    assert_eq!(text, "draft ready");
    let gate = gate.expect("gate opened");
    assert_eq!(gate.kind, DESIGN_GATE_KIND);
    phase::on_design_gate(&dir, &gate.question);
    // Typed revise: stays in design, no base.
    let prompt = gates.resume_prompt_for_reply(KEY, CH, "revise: add a rollback section");
    assert!(prompt.starts_with("[Gate resolved"), "{prompt}");
    let task = phase::state(&dir).unwrap();
    assert_eq!(
        (task.phase.as_str(), task.base_sha.as_str()),
        ("design", "")
    );
    // Asked again; the owner presses A.
    let (_, gate) = gates.apply_markers(&reply, KEY, CH);
    let gate = gate.unwrap();
    let Pressed::Turn { .. } = gate_card::press(&gates, &gate_card::custom_id(&gate, 0)) else {
        panic!("button press did not resolve")
    };
    assert_eq!(
        phase::state(&dir).unwrap(),
        Task {
            title: "add a login page".into(),
            phase: "implementing".into(),
            design_doc: "docs/designs/login.md".into(),
            base_sha: head.clone(),
            ..Default::default()
        }
    );
    // Already implementing: a stray approve is ignored.
    assert_eq!(
        phase::answer_design_gate(&dir, &gate.question, &gate.options, "approve", Some(&repo)),
        None
    );

    // A strike card and a thread with no task file: the phase hook leaves them alone.
    let ch3 = CH + 2;
    let strike = gates
        .open(
            KEY,
            ch3,
            "stop?",
            &["approve".into()],
            "",
            bot::orchestrator::GATE_KIND,
        )
        .unwrap();
    gates.resolve(KEY, &strike.id, "approve");
    let lone = gates
        .open(
            KEY,
            ch3,
            "approve design docs/designs/z.md?",
            &["approve".into()],
            "",
            DESIGN_GATE_KIND,
        )
        .unwrap();
    gates.resolve(KEY, &lone.id, "approve");
    assert_eq!(phase::state(&sessions.dir(ch3)), None, "no task, no file");
}

/// The role skill's gate line is the one the bot parses: kind `orchestrator_design`, the doc
/// path read from the question, approve as option A.
#[test]
fn the_role_skill_gate_line_is_the_one_the_bot_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let gates = GateStore::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let (_, gate) = gates.apply_markers(&skill_gate_line("x"), KEY, CH);
    let gate = gate.expect("the skill's gate line opens a gate");
    assert_eq!(gate.kind, DESIGN_GATE_KIND);
    assert_eq!(
        phase::design_doc_in(&gate.question).as_deref(),
        Some("docs/designs/x.md")
    );
    assert!(phase::is_approve(&gate.options, "A"), "{:?}", gate.options);
    assert!(!phase::is_approve(&gate.options, "B"), "{:?}", gate.options);
}

/// D7 (docs/designs/cpp-feedback-guards.md): the Brief section keeps git moves the guard refuses
/// out of coder briefs, and adds no SAENGHARNESS_GATE line (3 lines name the marker before D7).
#[test]
fn the_brief_section_keeps_refused_git_moves_with_the_orchestrator() {
    for must in [
        "Switching or renaming a branch, merging into another checkout",
        "`git -C <other checkout>`",
        "commit order in `constraints`",
        "`commit, then rebase`",
    ] {
        assert!(SKILL.contains(must), "missing {must:?}");
    }
    let gates = SKILL
        .lines()
        .filter(|l| l.contains(bot::gate::MARKER))
        .count();
    assert_eq!(gates, 3, "no new SAENGHARNESS_GATE line");
}

/// O.M7d (ROADMAP §State machines `handover`): the harness's `handover.json` closes the task
/// after the turn: the phase reads `handover` in the archived `turn.json`, then `idle`; the
/// handover, Notebook and repos files leave for `orchestrator/history/`; the next owner message
/// opens a fresh task. No handover file: nothing moves.
#[test]
fn a_handover_closes_the_task_and_the_next_message_opens_a_new_one() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(phase::on_turn_end(s), None, "no handover, no task");
    phase::on_owner_turn(s, "add a login page");
    let implementing = Task {
        title: "add a login page".into(),
        phase: "implementing".into(),
        design_doc: "docs/designs/login.md".into(),
        base_sha: "96aba64".into(),
        ..Default::default()
    };
    common::orchestrator_turn::write(s, &implementing).unwrap();
    assert_eq!(phase::on_turn_end(s), None, "a turn without handover");
    assert_eq!(phase::state(s).unwrap(), implementing);
    let orch = s.join("orchestrator");
    std::fs::write(orch.join("notebook.json"), "{}").unwrap();
    std::fs::write(orch.join("repos.json"), r#"{"extra": "x"}"#).unwrap();
    let record = common::orchestrator_turn::Handover {
        title: "add a login page".into(),
        items: vec!["W1 merged".into()],
        drift: "pass".into(),
        ..Default::default()
    };
    common::orchestrator_turn::write_handover(s, &record).unwrap();
    assert_eq!(phase::on_turn_end(s), Some(record));
    assert_eq!(
        phase::state(s).unwrap(),
        Task {
            phase: "idle".into(),
            ..Task::default()
        }
    );
    for gone in ["handover.json", "notebook.json", "repos.json"] {
        assert!(!orch.join(gone).exists(), "{gone} archived");
    }
    let mut archived: Vec<String> = std::fs::read_dir(orch.join("history"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    archived.sort_by_key(|n| n.rsplit('-').next().unwrap().to_owned());
    let labels: Vec<&str> = archived
        .iter()
        .map(|n| n.rsplit('-').next().unwrap())
        .collect();
    assert_eq!(
        labels,
        ["handover.json", "notebook.json", "repos.json", "turn.json"],
        "{archived:?}"
    );
    let turn = archived.iter().find(|n| n.ends_with("-turn.json")).unwrap();
    let closed: Task =
        serde_json::from_str(&std::fs::read_to_string(orch.join("history").join(turn)).unwrap())
            .unwrap();
    assert_eq!(
        (closed.phase.as_str(), closed.title.as_str()),
        ("handover", "add a login page")
    );
    // The next owner message starts over.
    assert_eq!(phase::on_owner_turn(s, "next task"), Some(Phase::Intake));
    assert_eq!(phase::state(s).unwrap().title, "next task");
    assert_eq!(phase::on_turn_end(s), None, "spent");
}

fn handover_file(s: &Path) {
    common::orchestrator_turn::write_handover(
        s,
        &common::orchestrator_turn::Handover {
            title: "t".into(),
            ..Default::default()
        },
    )
    .unwrap();
}

/// D1: an owner turn on a repo checked out on main opens the task in its own integration worktree
/// and branch (stored in the task); empty at close it is removed, with a commit it is kept.
#[test]
fn a_task_on_main_gets_an_integration_worktree_and_an_empty_one_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let root = tmp.path().join("repo-wt");
    let s = tmp.path().join("s1");
    assert_eq!(
        phase::on_owner_turn_in(&s, "add x", Some(&repo)),
        Some(Phase::Intake)
    );
    let task = phase::state(&s).unwrap();
    assert_eq!(
        task.work_branch.len(),
        "2026-11-27-101500".len(),
        "{task:?}"
    );
    assert_eq!(Path::new(&task.work_dir), root.join(&task.work_branch));
    assert_eq!(
        git(Path::new(&task.work_dir), &["branch", "--show-current"]),
        task.work_branch
    );
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    // Question-only task: no commit, clean tree -> removed at close.
    handover_file(&s);
    assert!(phase::on_turn_end(&s).is_some());
    assert!(!Path::new(&task.work_dir).exists(), "worktree removed");
    assert_eq!(git(&repo, &["branch", "--list", &task.work_branch]), "");

    // A commit of its own keeps the branch.
    let s2 = tmp.path().join("s2");
    phase::on_owner_turn_in(&s2, "add y", Some(&repo));
    let kept = phase::state(&s2).unwrap();
    let wt = PathBuf::from(&kept.work_dir);
    std::fs::write(wt.join("b.txt"), "b\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    handover_file(&s2);
    assert!(phase::on_turn_end(&s2).is_some());
    assert!(wt.is_dir(), "worktree with a commit kept");
    assert_eq!(
        git(&repo, &["branch", "--list", &kept.work_branch]).trim_start_matches(['*', '+', ' ']),
        kept.work_branch
    );
}

/// repo-branch-rules D2: the integration branch renamed after spawn (`git branch -m`): the close
/// removes the worktree and the renamed branch, not the recorded name.
#[test]
fn a_renamed_empty_integration_branch_is_removed_at_close() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "add x", Some(&repo));
    let task = phase::state(&s).unwrap();
    let wt = PathBuf::from(&task.work_dir);
    git(&wt, &["branch", "-m", "feature/x"]);
    handover_file(&s);
    assert!(phase::on_turn_end(&s).is_some());
    assert!(!wt.exists(), "worktree removed");
    assert_eq!(git(&repo, &["branch", "--list", "feature/x"]), "");
    assert_eq!(git(&repo, &["branch", "--list", &task.work_branch]), "");
}

/// Thread-settings P3/P9: in place, an owner turn on main opens the task with no integration
/// worktree and stores `base_tree` = the tree snapshot including the owner's uncommitted edit; an
/// open task never gets one later, the turn end and the close remove nothing, and the next task
/// starts without the old `base_tree`.
#[test]
fn orchestrator_phase_in_place_skips_the_integration_worktree_and_stores_base_tree() {
    use bot::thread_settings::Workspace;
    let tmp = tempfile::tempdir().unwrap();
    let (repo, head) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    std::fs::write(repo.join("a.txt"), "owner edit\n").unwrap();
    let s = tmp.path().join("s1");
    assert_eq!(
        phase::on_owner_turn_at(&s, "add x", Some(&repo), Workspace::InPlace),
        Some(Phase::Intake)
    );
    let task = phase::state(&s).unwrap();
    assert_eq!(
        (task.work_dir.as_str(), task.work_branch.as_str()),
        ("", "")
    );
    assert!(!tmp.path().join("repo-wt").exists(), "no worktree root");
    let tree = phase::base_tree(&s);
    assert_eq!(tree.len(), 40, "{tree}");
    assert_ne!(
        tree,
        git(&repo, &["rev-parse", "HEAD^{tree}"]),
        "uncommitted edit counted"
    );
    assert_eq!(
        git(&repo, &["show", &format!("{tree}:a.txt")]),
        "owner edit"
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head, "no commit made");
    assert_eq!(
        git(&repo, &["status", "--porcelain"]),
        "M a.txt",
        "index untouched"
    );
    // The harness reads the same field from turn.json.
    let raw: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(common::orchestrator_turn::path(&s)).unwrap(),
    )
    .unwrap();
    assert_eq!(raw["base_tree"], tree.as_str());
    // An open task in place never gets an integration worktree; base_tree survives the move.
    assert_eq!(
        phase::on_owner_turn_at(&s, "more", Some(&repo), Workspace::InPlace),
        None
    );
    assert_eq!(phase::state(&s).unwrap().work_dir, "");
    assert_eq!(
        phase::on_design_gate(&s, "approve design docs/x.md?"),
        Some(Phase::Design)
    );
    assert_eq!(phase::base_tree(&s), tree);
    // Empty work_dir: the turn end and the close remove nothing and do not fail.
    assert_eq!(phase::on_turn_end(&s), None);
    handover_file(&s);
    assert!(phase::on_turn_end(&s).is_some());
    assert_eq!(phase::base_tree(&s), "", "idle task drops the base");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
    // Worktree mode is unchanged: a worktree and no base_tree.
    let s2 = tmp.path().join("s2");
    phase::on_owner_turn_at(&s2, "add y", Some(&repo), Workspace::Worktree);
    assert!(Path::new(&phase::state(&s2).unwrap().work_dir).is_dir());
    assert_eq!(phase::base_tree(&s2), "");
}

/// P9: the in-place close notice names the checkout, the branch and committed yes/no.
#[test]
fn orchestrator_phase_in_place_notice_names_checkout_branch_and_commit_state() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let clean = phase::in_place_notice(&repo);
    assert!(clean.contains(&format!("`{}`", repo.display())), "{clean}");
    assert!(clean.contains("branch `main`"), "{clean}");
    assert!(clean.ends_with("committed: yes"), "{clean}");
    std::fs::write(repo.join("b.txt"), "x").unwrap();
    assert!(phase::in_place_notice(&repo).ends_with("committed: no"));
}

/// A thread repo that is not a git work tree: no ERROR path, no base_tree, notice says so.
#[test]
fn orchestrator_phase_in_place_on_a_non_git_dir_skips_git() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let notice = phase::in_place_notice(&dir);
    assert!(!notice.contains("committed"), "{notice}");
    assert!(notice.contains("not a git repo"), "{notice}");
    assert!(notice.contains(&format!("`{}`", dir.display())), "{notice}");
    let s = tmp.path().join("s");
    assert_eq!(
        phase::on_owner_turn_at(
            &s,
            "add x",
            Some(&dir),
            bot::thread_settings::Workspace::InPlace
        ),
        Some(Phase::Intake)
    );
    assert_eq!(phase::base_tree(&s), "");
}

/// P10: a workspace switch is allowed only with no open task.
#[test]
fn orchestrator_phase_is_idle_only_without_an_open_task() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path().join("s");
    assert!(phase::is_idle(&s), "no file");
    phase::on_owner_turn(&s, "x");
    assert!(!phase::is_idle(&s));
    handover_file(&s);
    phase::on_turn_end(&s);
    assert!(phase::is_idle(&s));
}

fn notebook(s: &Path, json: serde_json::Value) {
    let path = common::orchestrator_turn::notebook_path(s);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json.to_string()).unwrap();
}

/// D-W3: a turn end with no handover and no Notebook item removes the clean, commit-free
/// integration worktree and clears `work_dir`/`work_branch` (phase kept); the next owner turn on
/// the open task ensures a fresh one. An item, a dirty tree or a commit keeps it.
#[test]
fn a_question_only_turn_drops_the_integration_worktree_and_the_next_turn_ensures_one() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "what is x?", Some(&repo));
    let first = phase::state(&s).unwrap();
    assert!(Path::new(&first.work_dir).is_dir(), "{first:?}");
    assert_eq!(phase::on_turn_end(&s), None);
    assert!(
        !Path::new(&first.work_dir).exists(),
        "empty worktree removed"
    );
    assert_eq!(git(&repo, &["branch", "--list", &first.work_branch]), "");
    let cleared = phase::state(&s).unwrap();
    assert_eq!(
        (
            cleared.phase.as_str(),
            cleared.work_dir.as_str(),
            cleared.work_branch.as_str()
        ),
        ("intake", "", "")
    );

    // Open task, no work_dir: the owner's next turn gets a fresh one, phase unchanged.
    assert_eq!(phase::on_owner_turn_in(&s, "and y?", Some(&repo)), None);
    let task = phase::state(&s).unwrap();
    assert_eq!(task.phase, "intake");
    let wt = PathBuf::from(&task.work_dir);
    assert!(wt.is_dir(), "{task:?}");
    assert_eq!(wt, tmp.path().join("repo-wt").join(&task.work_branch));
    // A work_dir that is still there is kept as is.
    phase::on_owner_turn_in(&s, "more", Some(&repo));
    assert_eq!(phase::state(&s).unwrap(), task);

    // An item keeps it.
    notebook(
        &s,
        serde_json::json!({"items": [{"id": "W1"}], "agents": []}),
    );
    phase::on_turn_end(&s);
    assert!(wt.is_dir(), "kept with an item");
    assert_eq!(phase::state(&s).unwrap().work_dir, task.work_dir);
    // No item but a dirty tree keeps it.
    notebook(&s, serde_json::json!({"items": [], "agents": []}));
    std::fs::write(wt.join("new.txt"), "n\n").unwrap();
    phase::on_turn_end(&s);
    assert!(wt.is_dir(), "kept when dirty");
    assert_eq!(phase::state(&s).unwrap().work_dir, task.work_dir);
    // A commit of its own keeps it.
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    phase::on_turn_end(&s);
    assert!(wt.is_dir(), "kept with a commit");
    assert_eq!(phase::state(&s).unwrap().work_dir, task.work_dir);
}

/// The worktree root comes from the MAIN worktree: a thread bound to a linked worktree on main
/// gets `<main>-wt/<branch>`, never `<linked>-wt` or a nested `-wt/-wt`.
#[test]
fn a_linked_worktree_repo_gets_its_root_from_the_main_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    git(&repo, &["checkout", "-q", "-b", "dev"]);
    let linked = tmp.path().join("repo-wt").join("linked");
    git(
        &repo,
        &["worktree", "add", "-q", &linked.to_string_lossy(), "main"],
    );
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "x", Some(&linked));
    let task = phase::state(&s).unwrap();
    let wt = PathBuf::from(&task.work_dir);
    assert!(wt.is_dir(), "{task:?}");
    assert_eq!(
        std::fs::canonicalize(wt.parent().unwrap()).unwrap(),
        std::fs::canonicalize(tmp.path().join("repo-wt")).unwrap()
    );
    assert!(!task.work_dir.contains("-wt/repo-wt") && !task.work_dir.contains("-wt\\repo-wt"));
    assert!(!linked.join("linked-wt").exists() && !tmp.path().join("repo-wt/linked-wt").exists());
}

/// A deleted thread closes its open task: a merged clean child and the empty integration
/// worktree are removed, an unmerged child is kept and named; the task files are archived and
/// the phase reads idle; a second call does nothing.
#[test]
fn on_thread_gone_closes_the_task_and_names_what_it_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "add x", Some(&repo));
    let task = phase::state(&s).unwrap();
    let root = tmp.path().join("repo-wt");
    let (merged, unmerged) = (root.join("c1"), root.join("c2"));
    for (dir, branch) in [(&merged, "c1"), (&unmerged, "c2")] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                &dir.to_string_lossy(),
                "-b",
                branch,
                &task.work_branch,
            ],
        );
    }
    std::fs::write(unmerged.join("c.txt"), "c\n").unwrap();
    git(&unmerged, &["add", "-A"]);
    git(&unmerged, &["commit", "-q", "-m", "child work"]);
    notebook(
        &s,
        serde_json::json!({"items": [{"id": "W1"}], "agents": [
            {"name": "a1", "cwd": merged.to_string_lossy(), "branch": "c1", "status": "closed"},
            {"name": "a2", "cwd": unmerged.to_string_lossy(), "branch": "c2", "status": "open"},
            {"name": "r1", "cwd": task.work_dir, "branch": task.work_branch, "status": "open"}
        ]}),
    );
    let kept = phase::on_thread_gone(&s).expect("open task closed");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(
        kept[0].contains("c2") && kept[0].contains("unmerged"),
        "{kept:?}"
    );
    assert!(!merged.exists(), "merged clean child removed");
    assert_eq!(git(&repo, &["branch", "--list", "c1"]), "");
    assert!(unmerged.is_dir(), "unmerged child kept");
    assert!(
        !Path::new(&task.work_dir).exists(),
        "empty integration removed"
    );
    assert_eq!(phase::state(&s).unwrap().phase, "idle");
    assert!(
        !common::orchestrator_turn::notebook_path(&s).exists(),
        "archived"
    );
    assert_eq!(phase::on_thread_gone(&s), None, "idle: nothing to do");
    assert_eq!(phase::on_thread_gone(&tmp.path().join("none")), None);
}

/// MM.6: the integration worktree gets the gitignored files `.worktreeinclude` lists (a copy).
#[test]
fn the_integration_worktree_gets_the_listed_gitignored_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    std::fs::write(repo.join(".gitignore"), ".dev/\n").unwrap();
    std::fs::write(repo.join(".worktreeinclude"), "# dev\n.dev/config.toml\n").unwrap();
    git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
    git(&repo, &["commit", "-q", "-m", "include"]);
    std::fs::create_dir_all(repo.join(".dev")).unwrap();
    std::fs::write(repo.join(".dev/config.toml"), "k = 1\n").unwrap();
    std::fs::write(repo.join(".dev/bot.db"), "db").unwrap();
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "add x", Some(&repo));
    let wt = PathBuf::from(phase::state(&s).unwrap().work_dir);
    assert_eq!(
        std::fs::read_to_string(wt.join(".dev/config.toml")).unwrap(),
        "k = 1\n"
    );
    assert!(!wt.join(".dev/bot.db").exists(), "only listed files");
}

/// D1: a repo already on a work branch (or not a git tree) gets no worktree; the default root is
/// `<repo parent>/<repo dir name>-wt`.
#[test]
fn a_task_on_a_work_branch_gets_no_worktree_and_the_default_root_is_beside_the_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "2026-11-01-000000"]);
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "add x", Some(&repo));
    let task = phase::state(&s).unwrap();
    assert_eq!(
        (task.work_dir.as_str(), task.work_branch.as_str()),
        ("", "")
    );
    assert!(!tmp.path().join("repo-wt").exists());
    // Not a git tree: none either.
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    phase::on_owner_turn_in(&tmp.path().join("s2"), "x", Some(&plain));
    assert_eq!(phase::state(&tmp.path().join("s2")).unwrap().work_dir, "");
    // On main: <parent>/repo-wt/<branch>.
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let s3 = tmp.path().join("s3");
    phase::on_owner_turn_in(&s3, "x", Some(&repo));
    let t = phase::state(&s3).unwrap();
    assert_eq!(
        Path::new(&t.work_dir),
        tmp.path().join("repo-wt").join(&t.work_branch)
    );
}

/// D3 gate: the `orchestrator_merge` card's `merge` answer stores `<branch>@<head>` of the
/// request `merge_main` wrote in bot memory, exposed as env by `orchestrator_env`; `keep branch`, a
/// missing request and a closed task expose nothing.
#[test]
fn the_merge_gate_answer_writes_the_approval_through_the_gate_store() {
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "anvil", db()));
    let gates = GateStore::new(db());
    phase::attach(&gates, sessions.clone());
    let dir = sessions.dir(CH);
    let settings = common::config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let env_of = || {
        bot::harness::orchestrator_env(
            &settings,
            &dir,
            None,
            bot::thread_settings::Workspace::Worktree,
        )
        .into_iter()
        .find(|(k, _)| k == bot::harness::ORCH_MERGE_APPROVED_ENV)
        .map(|(_, v)| v)
    };
    let ask = || {
        std::fs::create_dir_all(dir.join("orchestrator")).unwrap();
        std::fs::write(
            dir.join("orchestrator/merge_request.json"),
            r#"{"branch":"2026-11-27-101500","head":"abc123"}"#,
        )
        .unwrap();
        let line = format!(
            "{} {{\"question\": \"merge 2026-11-27-101500 (abc123) into main?\", \"options\": [\"merge\", \"keep branch\"], \"kind\": \"{}\"}}",
            bot::gate::MARKER,
            phase::MERGE_GATE_KIND
        );
        gates.apply_markers(&line, KEY, CH).1.expect("gate opened")
    };
    // keep branch: no approval.
    let gate = ask();
    assert_eq!(gate.kind, phase::MERGE_GATE_KIND);
    gates.resume_prompt_for_reply(KEY, CH, "keep branch");
    assert_eq!(env_of(), None);
    // merge (button A): approval with the request's branch and head.
    let gate = ask();
    let Pressed::Turn { .. } = gate_card::press(&gates, &gate_card::custom_id(&gate, 0)) else {
        panic!("button press did not resolve")
    };
    assert_eq!(env_of().as_deref(), Some("2026-11-27-101500@abc123"));
    // The task closing clears it.
    common::orchestrator_turn::write_handover(&dir, &Default::default()).unwrap();
    phase::on_turn_end(&dir);
    assert_eq!(env_of(), None);
    phase::set_merge_approval(&dir, Some("2026-11-27-101500@abc123".into()));
    assert!(!dir.join("orchestrator/merge_approved.json").exists());
    // No request on disk: nothing approved.
    phase::set_merge_approval(&dir, None);
    std::fs::remove_file(dir.join("orchestrator/merge_request.json")).ok();
    assert!(!phase::answer_merge_gate(&dir, &["merge".into()], "merge"));
    assert_eq!(env_of(), None);
}

fn write_request(dir: &Path) {
    std::fs::create_dir_all(dir.join("orchestrator")).unwrap();
    std::fs::write(
        dir.join("orchestrator/merge_request.json"),
        r#"{"branch":"2026-11-29-101500","head":"abcdef0123456789","asked_at":1}"#,
    )
    .unwrap();
}

/// MC.W2 (a)+(d): a request file opens one `orchestrator_merge` gate (options `merge` /
/// `keep branch`); a second call and an already-open gate of that kind open none; the gate
/// outlives the store (same db reopened = a bot restart).
#[test]
fn a_merge_request_opens_one_gate_that_survives_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let gates = GateStore::new(db());
    let dir = tmp.path().join("s1");
    assert!(
        phase::open_merge_gate(&gates, KEY, CH, &dir).is_none(),
        "no request"
    );
    write_request(&dir);
    let gate = phase::open_merge_gate(&gates, KEY, CH, &dir).expect("gate opened");
    assert_eq!(gate.kind, phase::MERGE_GATE_KIND);
    assert_eq!(gate.options, ["merge", "keep branch"]);
    assert!(gate.question.contains("2026-11-29-101500") && gate.question.contains("abcdef01"));
    assert!(
        !gate.question.contains("abcdef012"),
        "head cut to 8: {}",
        gate.question
    );
    assert!(
        phase::open_merge_gate(&gates, KEY, CH, &dir).is_none(),
        "second call"
    );
    assert_eq!(gates.open_gates(KEY).len(), 1);
    // Another thread has its own gate.
    assert!(phase::open_merge_gate(&gates, KEY, CH + 1, &dir).is_some());
    // Restart: reopen the store on the same db.
    let again = GateStore::new(db());
    let open = again.get_open(KEY, CH).expect("gate still open");
    assert_eq!(
        (open.id.as_str(), open.kind.as_str()),
        (gate.id.as_str(), phase::MERGE_GATE_KIND)
    );
    assert!(
        phase::open_merge_gate(&again, KEY, CH, &dir).is_none(),
        "already open"
    );
    // A corrupt request opens nothing.
    std::fs::write(dir.join("orchestrator/merge_request.json"), "{nope").unwrap();
    assert!(phase::open_merge_gate(&again, KEY, CH + 2, &dir).is_none());
}

/// W5 (design main-only-repos D7 step 6): a main-only request's card says the task lands as one
/// commit on main and shows the diffstat `merge_main` recorded; a plain request's card does not.
#[test]
fn a_main_only_merge_card_names_one_commit_on_main_and_its_diffstat() {
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let gates = GateStore::new(db());
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let main_only = tmp.path().join("s1");
    std::fs::create_dir_all(main_only.join("orchestrator")).unwrap();
    std::fs::write(
        main_only.join("orchestrator/merge_request.json"),
        r#"{"branch":"2026-11-29-101500","head":"abcdef0123456789","asked_at":1,"main_only":true,"diffstat":" 2 files changed, 3 insertions(+)"}"#,
    )
    .unwrap();
    let gate = phase::open_merge_gate(&gates, KEY, CH, &main_only).expect("gate opened");
    assert!(
        gate.question
            .contains("one commit on main (main-only repo)"),
        "{}",
        gate.question
    );
    assert!(
        gate.question.contains("2 files changed, 3 insertions(+)"),
        "{}",
        gate.question
    );
    assert_eq!(gate.options, ["merge", "keep branch"]);
    let plain = tmp.path().join("s2");
    write_request(&plain);
    let gate = phase::open_merge_gate(&gates, KEY, CH + 1, &plain).expect("gate opened");
    assert_eq!(
        gate.question,
        "merge 2026-11-29-101500 (abcdef01) into main?"
    );
}

/// MC.W2 (b): `merge` stores `<branch>@<head>`; `keep branch` writes `merge_declined.json` and
/// deletes the request, storing nothing.
#[test]
fn keep_branch_writes_merge_declined_and_deletes_the_request() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("s1");
    let opts = ["merge".to_owned(), "keep branch".to_owned()];
    write_request(&dir);
    assert!(phase::answer_merge_gate(&dir, &opts, "merge"));
    assert_eq!(
        phase::merge_approval(&dir).as_deref(),
        Some("2026-11-29-101500@abcdef0123456789")
    );
    assert!(
        dir.join("orchestrator/merge_request.json").is_file(),
        "merge keeps the request"
    );
    assert!(!phase::answer_merge_gate(&dir, &opts, "keep branch"));
    assert_eq!(phase::merge_approval(&dir), None);
    assert!(!dir.join("orchestrator/merge_request.json").exists());
    let declined: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("orchestrator/merge_declined.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(declined["branch"], "2026-11-29-101500");
    assert_eq!(declined["head"], "abcdef0123456789");
    assert!(declined["at"].as_i64().unwrap() > 0);
}

/// MC.W2 (c): a turn end with no request left clears the approval; with a request it stays.
#[test]
fn turn_end_clears_the_approval_once_no_request_is_left() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("s1");
    write_request(&dir);
    phase::set_merge_approval(&dir, Some("b@h".into()));
    phase::on_turn_end(&dir);
    assert_eq!(
        phase::merge_approval(&dir).as_deref(),
        Some("b@h"),
        "request pending"
    );
    std::fs::remove_file(dir.join("orchestrator/merge_request.json")).unwrap();
    phase::on_turn_end(&dir);
    assert_eq!(phase::merge_approval(&dir), None);
}

/// W1 review D1: when the new task cannot be stored, the worktree and branch just made are removed.
#[test]
fn a_task_that_cannot_be_stored_leaves_no_worktree_or_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let root = tmp.path().join("repo-wt");
    let s = tmp.path().join("s1");
    std::fs::create_dir_all(&s).unwrap();
    // `orchestrator` is a file: turn.json cannot be written.
    std::fs::write(s.join("orchestrator"), "x").unwrap();
    let before = git(&repo, &["branch", "--list"]);
    assert_eq!(phase::on_owner_turn_in(&s, "add x", Some(&repo)), None);
    // `git init` may name the first branch `master`, so compare with the list before the call.
    assert_eq!(
        git(&repo, &["branch", "--list"]),
        before,
        "no branch left behind"
    );
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
    assert!(!root.is_dir() || std::fs::read_dir(&root).unwrap().next().is_none());
}

/// W1 review D2: an integration worktree with an untracked file is kept at close.
#[test]
fn an_integration_worktree_with_an_untracked_file_is_kept_at_close() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "-B", "main"]);
    let s = tmp.path().join("s1");
    phase::on_owner_turn_in(&s, "add x", Some(&repo));
    let task = phase::state(&s).unwrap();
    std::fs::write(Path::new(&task.work_dir).join("notes.txt"), "keep me\n").unwrap();
    handover_file(&s);
    assert!(phase::on_turn_end(&s).is_some());
    assert!(Path::new(&task.work_dir).join("notes.txt").is_file());
    assert_ne!(git(&repo, &["branch", "--list", &task.work_branch]), "");
}

/// W1 review D3: the close notice (jobs.rs) names the branch unless `main == merged`.
#[test]
fn the_close_notice_names_the_branch_unless_main_is_merged() {
    use common::orchestrator_turn::Handover;
    let h = |branch: &str, main: &str| Handover {
        branch: branch.into(),
        main: main.into(),
        ..Default::default()
    };
    for main in ["owner", "failed"] {
        let n = phase::branch_notice(&h("2026-11-27-101500", main)).expect("notice");
        assert!(n.contains("`2026-11-27-101500`"), "{n}");
    }
    let failed = phase::branch_notice(&h("2026-11-27-101500", "failed")).unwrap();
    let owner = phase::branch_notice(&h("2026-11-27-101500", "owner")).unwrap();
    assert_ne!(failed, owner, "failed names the failed merge");
    assert!(
        failed.contains("failed") || failed.contains("ไม่สำเร็จ"),
        "{failed}"
    );
    assert_eq!(
        phase::branch_notice(&h("2026-11-27-101500", "merged")),
        None
    );
    assert_eq!(phase::branch_notice(&h("", "-")), None);
    // Kept worktrees are named, with or without a main notice.
    let left = Handover {
        leftovers: vec!["C:/r-wt/c2 c2: unmerged into main".into()],
        ..h("", "-")
    };
    let n = phase::branch_notice(&left).expect("leftovers notice");
    assert!(
        n.contains("kept: `C:/r-wt/c2 c2: unmerged into main`"),
        "{n}"
    );
    let both = phase::branch_notice(&Handover {
        leftovers: left.leftovers.clone(),
        ..h("2026-11-27-101500", "owner")
    })
    .unwrap();
    assert!(
        both.contains("`2026-11-27-101500`") && both.contains("c2: unmerged"),
        "{both}"
    );
}
