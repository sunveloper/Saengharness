//! O.M7d (ROADMAP M7, docs/orchestrator.md#merge-and-handover): the orchestrator's integration
//! tools. `merge_branch` merges an accepted item's branch (guard `merge`: never an unaccepted
//! item, never into main, never a dirty tree; a conflict is aborted and recorded), the turn-end
//! tree diff excuses what it merged, `notebook handover` needs every item merged or closed and a
//! passed drift review, a drift brief gets its EGM persona, `add_repo` registers up to 3 extra checkouts and
//! `merge_main {repo}` lands each (a non-solo repo pushes its branch, never main).

use std::path::{Path, PathBuf};

use harness::roles::Role;
use harness::shell_guard;
use harness::tools::merge::{self, AddRepo, MergeBranch};
use harness::tools::notebook::{self, Notebook, NotebookTool, Spawn};
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

use crate::{in_place_seam, main_only_seam};

const ORCH: &str = "orchestrator";
const MERGE_TAG: &str = "[guard: merge]";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    /// The orchestrator's work tree, on branch `orch`.
    orch: PathBuf,
    /// coder-1's worktree, on branch `coder-1`.
    child: PathBuf,
    session: PathBuf,
}

impl Rig {
    fn ctx(&self) -> ToolCtx {
        ToolCtx {
            cwd: self.orch.clone(),
            session_dir: self.session.clone(),
            read_allow: Vec::new(),
            read_allow_all: true,
        }
    }
    fn commit(&self, dir: &Path, rel: &str, text: &str) {
        std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.join(rel), text).unwrap();
        git(dir, &["add", rel]);
        git(dir, &["commit", "-q", "-m", rel]);
    }
    async fn merge(&self, agent: &str) -> String {
        MergeBranch
            .call(json!({"agent": agent}), &self.ctx())
            .await
            .unwrap()
    }
    async fn notebook(&self, input: Value) -> String {
        NotebookTool.call(input, &self.ctx()).await.unwrap()
    }
    fn item(&self, id: &str) -> notebook::Item {
        notebook::load(&self.session)
            .items
            .into_iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("no item {id}"))
    }
}

fn init_repo(dir: &Path, branch: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", branch]);
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "core.autocrlf", "false"]);
}

/// A repo on `main`, the orchestrator's worktree on `orch`, coder-1's on `coder-1`, and a
/// Notebook where coder-1 owns W1 (status `status`).
fn rig(status: &str) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    init_repo(&root, "main");
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    git(&root, &["add", "a.txt"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let orch = tmp.path().join("wt-orch");
    let child = tmp.path().join("wt-coder-1");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            orch.to_str().unwrap(),
            "-b",
            "orch",
            "HEAD",
        ],
    );
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            child.to_str().unwrap(),
            "-b",
            "coder-1",
            "HEAD",
        ],
    );
    let session = tmp.path().join("sessions").join("7");
    std::fs::create_dir_all(&session).unwrap();
    notebook::on_spawn(
        &session,
        ORCH,
        &Spawn {
            name: "coder-1".into(),
            role: "coder".into(),
            profile: String::new(),
            model: String::new(),
            cwd: child.to_string_lossy().into_owned(),
            branch: "coder-1".into(),
        },
    );
    let mut nb: Notebook = notebook::load(&session);
    nb.items.push(notebook::Item {
        id: "W1".into(),
        status: status.into(),
        owner_agent: "coder-1".into(),
        ..notebook::Item::default()
    });
    notebook::save(&session, &nb).unwrap();
    Rig {
        _tmp: tmp,
        root,
        orch,
        child,
        session,
    }
}

/// `SAENGHARNESS_WORKTREE_CLEANUP` is process-wide: a test that sets it, or asserts a cleanup
/// outcome, holds this lock (`notebook.rs` shares it).
pub(crate) fn cleanup_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn error_of(out: &str) -> String {
    let v: Value = serde_json::from_str(out).unwrap_or_else(|_| panic!("not json: {out}"));
    v["errorMessage"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error: {out}"))
        .to_owned()
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn an_accepted_items_branch_merges_and_the_item_reads_merged() {
    let _g = cleanup_lock();
    let r = rig("accepted");
    r.commit(&r.child, "src/login.rs", "fn login() {}\n");
    let head_before = git(&r.orch, &["rev-parse", "HEAD"]);
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["merged"], true, "{out}");
    assert_eq!(v["into"], "orch", "{out}");
    assert_eq!(v["items"], json!(["W1"]), "{out}");
    assert_eq!(v["files"], json!(["src/login.rs"]), "{out}");
    // P3: the merged clean child's worktree and branch are gone, its row closed.
    assert_eq!(v["cleanup"], "removed", "{out}");
    assert!(!r.child.exists());
    assert_eq!(git(&r.root, &["branch", "--list", "coder-1"]), "");
    let row = notebook::load(&r.session).agents.remove(0);
    assert_eq!((row.status.as_str(), row.cwd.as_str()), ("closed", ""));
    // A real --no-ff merge commit on the orchestrator's branch: two parents.
    let parents = git(&r.orch, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split(' ').count(), 3, "{parents}");
    assert!(parents.contains(&head_before), "{parents}");
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/login.rs")).unwrap(),
        "fn login() {}\n"
    );
    let it = r.item("W1");
    assert_eq!(
        (it.status.as_str(), it.branch.as_str()),
        ("merged", "coder-1")
    );
    let nb = notebook::load(&r.session);
    assert!(
        nb.events
            .iter()
            .any(|e| e.kind == "merge" && e.detail == "coder-1 merged"),
        "{:?}",
        nb.events
    );
    // main never moved.
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
    // A second merge: nothing left.
    let again = error_of(&r.merge("coder-1").await);
    assert!(
        again.contains("owns no open work item") || again.contains("merged already"),
        "{again}"
    );
    assert!(again.ends_with(MERGE_TAG), "{again}");
}

#[tokio::test]
async fn the_merge_gate_refuses_an_unaccepted_item_an_unknown_agent_main_and_a_dirty_tree() {
    for status in ["working", "reported", "reviewed", "revising", "in_review"] {
        let r = rig(status);
        r.commit(&r.child, "src/x.rs", "x\n");
        let head = git(&r.orch, &["rev-parse", "HEAD"]);
        let e = error_of(&r.merge("coder-1").await);
        assert!(
            e.starts_with("[BLOCKED] merge_branch: W1 is "),
            "{status}: {e}"
        );
        assert!(e.contains("accept it first"), "{e}");
        // Design role-guidebook D3: merge:not_accepted routes to a reviewer pass.
        assert!(
            e.ends_with(&format!(
                "Nothing was merged. authorized: [reviewer]; next: delegate. For new work: agent {{agent: \"reviewer\", read_only: true, brief: {{work_item, kind: \"new\", goal, files: {{read}}, acceptance, report}}}}. {MERGE_TAG}"
            )),
            "{e}"
        );
        assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head, "{status}");
        assert_eq!(r.item("W1").status, status);
    }
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    let e = error_of(&r.merge("ghost").await);
    assert!(
        e.contains("no agent \"ghost\" in the Notebook (agents: coder-1)"),
        "{e}"
    );
    // Uncommitted work left in the child's worktree.
    std::fs::write(r.child.join("left.txt"), "?\n").unwrap();
    let e = error_of(&r.merge("coder-1").await);
    assert!(e.contains("left uncommitted changes"), "{e}");
    assert!(e.contains("left.txt"), "{e}");
    std::fs::remove_file(r.child.join("left.txt")).unwrap();
    // A tracked file the orchestrator changed and did not commit.
    std::fs::write(r.orch.join("a.txt"), "dirty\n").unwrap();
    let e = error_of(&r.merge("coder-1").await);
    assert!(e.contains("your tree has uncommitted changes"), "{e}");
    git(&r.orch, &["checkout", "--", "a.txt"]);
    // The orchestrator on main: refused, the owner merges into main.
    git(&r.orch, &["switch", "-q", "--detach"]);
    let e = error_of(&r.merge("coder-1").await);
    assert!(e.contains("detached HEAD"), "{e}");
    git(&r.root, &["switch", "-q", "--detach"]);
    git(&r.orch, &["switch", "-q", "main"]);
    let e = error_of(&r.merge("coder-1").await);
    assert!(
        e.contains("is on `main`; the owner merges into `main`"),
        "{e}"
    );
    assert_eq!(git(&r.orch, &["rev-list", "--count", "main"]), "1");
    assert_eq!(r.item("W1").status, "accepted");
    // A bad argument is an invalid-input error.
    assert!(MergeBranch.call(json!({}), &r.ctx()).await.is_err());
}

#[tokio::test]
async fn a_conflict_is_aborted_and_the_item_reads_conflict() {
    let r = rig("accepted");
    r.commit(&r.child, "a.txt", "child\n");
    r.commit(&r.orch, "a.txt", "orch\n");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let e = error_of(&r.merge("coder-1").await);
    assert!(
        e.starts_with("merge_branch: coder-1 conflicts with `orch` in a.txt"),
        "{e}"
    );
    assert!(e.contains("send coder-1 a revision"), "{e}");
    assert!(e.contains("authorized: [coder]; next: delegate."), "{e}");
    assert!(e.ends_with(MERGE_TAG), "{e}");
    // Aborted: HEAD, tree and index as before.
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&r.orch, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(r.orch.join("a.txt")).unwrap(),
        "orch\n"
    );
    assert_eq!(r.item("W1").status, "conflict");
    let nb = notebook::load(&r.session);
    assert!(
        nb.events
            .iter()
            .any(|e| e.kind == "merge" && e.detail == "coder-1 conflict: a.txt"),
        "{:?}",
        nb.events
    );
}

/// The merge is a system action: the turn-end tree diff (layer 4) does not restore the source
/// files it brought in, while a source edit the orchestrator made itself is still restored.
#[tokio::test]
async fn the_turn_end_check_excuses_merged_paths_only() {
    let r = rig("accepted");
    r.commit(&r.child, "src/login.rs", "fn login() {}\n");
    let ctx = r.ctx();
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    r.merge("coder-1").await;
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx),
        None,
        "the merged file is excused"
    );
    assert!(r.orch.join("src/login.rs").exists());
    // The excusal is spent: the next turn judges every change again.
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    std::fs::write(r.orch.join("src/login.rs"), "edited\n").unwrap();
    let refusal = shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx)
        .expect("an orchestrator source edit is restored");
    assert_eq!(refusal.paths, ["src/login.rs"]);
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/login.rs")).unwrap(),
        "fn login() {}\n"
    );
}

#[tokio::test]
async fn a_drift_brief_gets_its_persona_and_the_design_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    common::orchestrator_turn::write(
        s,
        &common::orchestrator_turn::Task {
            title: "login".into(),
            phase: "implementing".into(),
            design_doc: "docs/designs/login.md".into(),
            base_sha: "96aba64".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let value =
        json!({"work_item": "DRIFT", "kind": "drift", "goal": "compare the code with the design"});
    let mut brief = harness::brief::parse(&value, "reviewer").unwrap();
    notebook::drift_brief(s, &mut brief);
    assert_eq!(brief.persona.as_deref(), Some(notebook::DRIFT_PERSONA));
    assert_eq!(notebook::DRIFT_PERSONA, "codebase_details");
    assert!(harness::brief::PERSONAS.contains(&notebook::DRIFT_PERSONA));
    assert!(
        brief
            .context
            .contains(&"Design doc (approved): docs/designs/login.md".to_string()),
        "{:?}",
        brief.context
    );
    assert!(
        brief
            .context
            .iter()
            .any(|c| c.contains("`git diff 96aba64..HEAD`")),
        "{:?}",
        brief.context
    );
    assert!(
        brief
            .context
            .iter()
            .any(|c| c.contains("`git diff --stat 96aba64..HEAD`")
                && c.contains("read the design doc first")),
        "{:?}",
        brief.context
    );
    assert!(
        brief
            .context
            .iter()
            .any(|c| c.contains("cargo test -p <pkg> <filter>") && c.contains("Verification")),
        "{:?}",
        brief.context
    );
    // Idempotent; a persona the brief names stays; another kind is untouched.
    let before = brief.context.len();
    notebook::drift_brief(s, &mut brief);
    assert_eq!(brief.context.len(), before);
    let named =
        json!({"work_item": "DRIFT", "kind": "drift", "goal": "g", "persona": "structural"});
    let mut named = harness::brief::parse(&named, "reviewer").unwrap();
    notebook::drift_brief(s, &mut named);
    assert_eq!(named.persona.as_deref(), Some("structural"));
    let review = json!({"work_item": "W1", "kind": "review", "goal": "g"});
    let mut review = harness::brief::parse(&review, "reviewer").unwrap();
    notebook::drift_brief(s, &mut review);
    assert_eq!((review.persona, review.context.len()), (None, 0));
    // The brief marks its item a drift item.
    notebook::on_brief(s, ORCH, "reviewer-9", "reviewer", &brief);
    let nb = notebook::load(s);
    assert!(
        nb.items.iter().any(|i| i.id == "DRIFT" && i.drift),
        "{:?}",
        nb.items
    );
}

fn passed_drift(session: &Path) {
    let mut nb = notebook::load(session);
    nb.items.push(notebook::Item {
        id: "DRIFT".into(),
        status: "reviewed".into(),
        reviewer_agent: "reviewer-9".into(),
        drift: true,
        last_review: Some(notebook::Report {
            id: "R3".into(),
            status: "pass".into(),
            mismatches: 0,
            verified_evidence: 2,
        }),
        ..notebook::Item::default()
    });
    notebook::save(session, &nb).unwrap();
}

#[tokio::test]
async fn handover_needs_every_item_merged_and_a_passed_drift_review() {
    let r = rig("accepted");
    r.commit(&r.child, "src/login.rs", "fn login() {}\n");
    common::orchestrator_turn::write(
        &r.session,
        &common::orchestrator_turn::Task {
            title: "add a login page".into(),
            phase: "implementing".into(),
            design_doc: "docs/designs/login.md".into(),
            base_sha: git(&r.orch, &["rev-parse", "HEAD"]),
            ..Default::default()
        },
    )
    .unwrap();
    // W1 accepted but not merged.
    let e = error_of(&r.notebook(json!({"action": "handover"})).await);
    assert!(
        e.starts_with(
            "handover refused: W1 is accepted: merge it (merge_branch {agent: \"coder-1\"})"
        ),
        "{e}"
    );
    assert!(e.ends_with(MERGE_TAG), "{e}");
    r.merge("coder-1").await;
    // Merged, but no drift review after an approved design.
    let e = error_of(&r.notebook(json!({"action": "handover"})).await);
    assert!(
        e.contains("no passed drift review of docs/designs/login.md"),
        "{e}"
    );
    assert!(
        e.contains("kind \\\"drift\\\"") || e.contains("kind \"drift\""),
        "{e}"
    );
    assert!(common::orchestrator_turn::read_handover(&r.session).is_none());
    // An unverified drift pass does not count.
    passed_drift(&r.session);
    let mut nb = notebook::load(&r.session);
    nb.items
        .last_mut()
        .unwrap()
        .last_review
        .as_mut()
        .unwrap()
        .verified_evidence = 0;
    notebook::save(&r.session, &nb).unwrap();
    let e = error_of(&r.notebook(json!({"action": "handover"})).await);
    assert!(e.contains("no passed drift review"), "{e}");
    // A verified pass: the handover is written for the bot.
    let mut nb = notebook::load(&r.session);
    nb.items
        .last_mut()
        .unwrap()
        .last_review
        .as_mut()
        .unwrap()
        .verified_evidence = 2;
    notebook::save(&r.session, &nb).unwrap();
    let out: Value =
        serde_json::from_str(&r.notebook(json!({"action": "handover"})).await).unwrap();
    assert_eq!(out["handover"], true, "{out}");
    assert_eq!(out["drift"], "pass", "{out}");
    let h = common::orchestrator_turn::read_handover(&r.session).expect("written");
    assert_eq!(h.title, "add a login page");
    assert_eq!(h.items, ["W1 merged", "DRIFT reviewed"]);
    assert_eq!(h.head, git(&r.orch, &["rev-parse", "HEAD"]));
    assert_eq!(h.drift, "pass");
    assert!(
        notebook::load(&r.session)
            .events
            .iter()
            .any(|e| e.kind == "handover"),
        "event"
    );
}

#[tokio::test]
async fn handover_without_a_design_needs_no_drift_and_an_override_is_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let ctx = ToolCtx {
        cwd: s.to_path_buf(),
        session_dir: s.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: true,
    };
    // An investigation only: a scout's item with no owner, reported.
    let mut nb = Notebook::default();
    nb.items.push(notebook::Item {
        id: "S1".into(),
        status: "reported".into(),
        ..notebook::Item::default()
    });
    notebook::save(s, &nb).unwrap();
    let out: Value = serde_json::from_str(
        &NotebookTool
            .call(json!({"action": "handover"}), &ctx)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(out["drift"], "not needed", "{out}");
    // A scout still working blocks it.
    nb.items[0].status = "working".into();
    notebook::save(s, &nb).unwrap();
    let e = error_of(
        &NotebookTool
            .call(json!({"action": "handover"}), &ctx)
            .await
            .unwrap(),
    );
    assert!(
        e.contains("S1 is working: wait for its report or close it"),
        "{e}"
    );
    // After an approved design, override_reason stands in for the drift review.
    nb.items[0].status = "cancelled".into();
    nb.items.push(notebook::Item {
        id: "W2".into(),
        status: "merged".into(),
        owner_agent: "coder-2".into(),
        override_reason: "owner reviewed it live".into(),
        ..notebook::Item::default()
    });
    notebook::save(s, &nb).unwrap();
    common::orchestrator_turn::write(
        s,
        &common::orchestrator_turn::Task {
            phase: "implementing".into(),
            base_sha: "96aba64".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let out: Value = serde_json::from_str(
        &NotebookTool
            .call(
                json!({"action": "handover", "override_reason": "a one-line fix"}),
                &ctx,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(out["drift"], "override: a one-line fix", "{out}");
    let h = common::orchestrator_turn::read_handover(s).unwrap();
    assert_eq!(h.overrides, ["W2: owner reviewed it live"]);
    assert_eq!(h.head, "", "not a git tree");
}

#[tokio::test]
async fn add_repo_registers_one_extra_checkout_and_its_worktree_passes_the_child_guard() {
    let r = rig("accepted");
    let extra = r._tmp.path().join("extra");
    init_repo(&extra, "main");
    std::fs::write(extra.join("b.txt"), "b\n").unwrap();
    git(&extra, &["add", "b.txt"]);
    git(&extra, &["commit", "-q", "-m", "init"]);
    let ctx = r.ctx();
    let add = |p: &Path| AddRepo.call(json!({"path": p.to_string_lossy()}), &ctx);
    // Refusals: relative, not a repo, the thread's own repo, not a root.
    let e = error_of(
        &AddRepo
            .call(json!({"path": "extra"}), &r.ctx())
            .await
            .unwrap(),
    );
    assert!(e.contains("expected an absolute checkout root"), "{e}");
    let e = error_of(&add(&r._tmp.path().join("nowhere")).await.unwrap());
    assert!(e.contains("not a git checkout"), "{e}");
    let e = error_of(&add(&r.root).await.unwrap());
    assert!(e.contains("the thread's own repo"), "{e}");
    std::fs::create_dir_all(extra.join("sub")).unwrap();
    let e = error_of(&add(&extra.join("sub")).await.unwrap());
    assert!(e.contains("not a checkout root"), "{e}");
    assert!(merge::extra_repos(&r.session).is_empty());
    // Registered.
    let v: Value = serde_json::from_str(&add(&extra).await.unwrap()).unwrap();
    assert_eq!(v["repo"], "extra", "{v}");
    let registered = extra.canonicalize().unwrap();
    assert_eq!(merge::extra_repos(&r.session), vec![registered.clone()]);
    assert!(common::orchestrator_turn::repos_path(&r.session).exists());
    // A worktree of the extra checkout is judged against it, not the thread's repo.
    let wt = r._tmp.path().join("wt-extra");
    git(
        &extra,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            "coder-x",
            "HEAD",
        ],
    );
    assert_eq!(
        merge::extra_repo_of(&r.session, &wt),
        Some(registered.clone())
    );
    assert_eq!(merge::extra_repo_of(&r.session, &r.child), None);
    assert!(matches!(
        harness::tools::worktree::check_child_cwd(&registered, Some(&wt), false),
        harness::tools::worktree::Verdict::Allowed { .. }
    ));
    // A corrupt registration reads none.
    std::fs::write(common::orchestrator_turn::repos_path(&r.session), "{x").unwrap();
    assert!(merge::extra_repos(&r.session).is_empty());
}

/// W4.a (D4): several extra checkouts up to the cap (default 3); a duplicate and a fourth are
/// refused; a legacy single-path `repos.json` reads as a list of one.
#[tokio::test]
async fn add_repo_registers_up_to_the_cap_and_refuses_a_duplicate() {
    let r = rig("accepted");
    let repos: Vec<PathBuf> = (1..=4)
        .map(|n| {
            let dir = r._tmp.path().join(format!("extra{n}"));
            init_repo(&dir, "main");
            r.commit(&dir, "b.txt", "b\n");
            dir.canonicalize().unwrap()
        })
        .collect();
    let ctx = r.ctx();
    let add = |p: &Path| AddRepo.call(json!({"path": p.to_string_lossy()}), &ctx);
    for repo in &repos[..2] {
        let v: Value = serde_json::from_str(&add(repo).await.unwrap()).unwrap();
        assert_eq!(v["repo"], "extra", "{v}");
    }
    assert_eq!(merge::extra_repos(&r.session), repos[..2].to_vec());
    // Each worktree maps to its own checkout.
    let wt = r._tmp.path().join("wt-extra2");
    git(
        &repos[1],
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            "x",
            "HEAD",
        ],
    );
    assert_eq!(
        merge::extra_repo_of(&r.session, &wt),
        Some(repos[1].clone())
    );
    // D4: the same root again only updates its recorded branch.
    let v: Value = serde_json::from_str(&add(&repos[0]).await.unwrap()).unwrap();
    assert_eq!(
        (v["updated"].clone(), v["branch"].clone()),
        (json!(true), json!("main")),
        "{v}"
    );
    assert_eq!(merge::extra_repos(&r.session), repos[..2].to_vec());
    let e = error_of(&add(&wt).await.unwrap_or_default());
    assert!(
        e.contains("already registered") || e.contains("not a checkout root"),
        "{e}"
    );
    add(&repos[2]).await.unwrap();
    let e = error_of(&add(&repos[3]).await.unwrap());
    assert!(e.contains("at most 3 extra checkouts"), "{e}");
    assert_eq!(merge::extra_repos(&r.session), repos[..3].to_vec());
    // Legacy file: `{"extra": "<path>"}`.
    std::fs::write(
        common::orchestrator_turn::repos_path(&r.session),
        json!({"extra": repos[0]}).to_string(),
    )
    .unwrap();
    assert_eq!(merge::extra_repos(&r.session), vec![repos[0].clone()]);
    let v: Value = serde_json::from_str(&add(&repos[1]).await.unwrap()).unwrap();
    assert_eq!(v["repo"], "extra", "{v}");
    assert_eq!(merge::extra_repos(&r.session), repos[..2].to_vec());
}

/// D1 (docs/designs/main-only-repos.md): `add_repo` refuses a checkout `[orchestrator]
/// main_only_repos` marks (the bot passes the raw entries newline-joined); a checkout it does not
/// match is registered as today.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn add_repo_refuses_a_main_only_checkout() {
    // `[[orchestrator] main_only_repos]` is process-wide: hold the binary-wide lock for the whole
    // test. `SAENGHARNESS_ORCH_MAIN_ONLY` is deliberately not set here: `merge_branch` reads it now,
    // and a process-wide flag would put the merge tests running beside this one in patch mode.
    let _env = crate::main_only_lock();
    let r = rig("accepted");
    let extra = r._tmp.path().join("extra");
    init_repo(&extra, "main");
    r.commit(&extra, "b.txt", "b\n");
    let root = extra.canonicalize().unwrap();
    unsafe {
        std::env::set_var(
            merge::MAIN_ONLY_REPOS_ENV,
            format!("github.com/acme/other\n{}", root.display()),
        )
    };
    let ctx = r.ctx();
    let e = error_of(
        &AddRepo
            .call(json!({"path": root.to_string_lossy()}), &ctx)
            .await
            .unwrap(),
    );
    assert!(
        e.contains(&format!(
            "add_repo: {} is main-only; not supported for an extra checkout in v1",
            root.display()
        )),
        "{e}"
    );
    assert!(e.contains("[guard: merge]"), "{e}");
    assert!(
        merge::extra_repos(&r.session).is_empty(),
        "nothing registered"
    );
    // A checkout the entries do not match still registers.
    let other = r._tmp.path().join("other");
    init_repo(&other, "main");
    r.commit(&other, "c.txt", "c\n");
    let v: Value = serde_json::from_str(
        &AddRepo
            .call(
                json!({"path": other.canonicalize().unwrap().to_string_lossy()}),
                &ctx,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["repo"], "extra", "{v}");
    unsafe { std::env::remove_var(merge::MAIN_ONLY_REPOS_ENV) };
}

/// A repo `<name>` on `main` with `origin` (fetch URL `url`, push = a bare repo) and its
/// worktree `<name>-int` on work branch `int` one commit ahead (what merge_branch merged into),
/// registered with add_repo. Returns (main checkout, registered worktree, bare).
async fn extra_with_int(r: &Rig, name: &str, url: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = r._tmp.path().join(name);
    init_repo(&dir, "main");
    r.commit(&dir, "b.txt", "b\n");
    let bare = add_origin(&dir, url);
    git(&dir, &["push", "-q", "-u", "origin", "main"]);
    let int = r._tmp.path().join(format!("{name}-int"));
    git(
        &dir,
        &[
            "worktree",
            "add",
            "-q",
            int.to_str().unwrap(),
            "-b",
            "int",
            "HEAD",
        ],
    );
    r.commit(&int, "feature.txt", "feature\n");
    let out = AddRepo
        .call(json!({"path": int.to_string_lossy()}), &r.ctx())
        .await
        .unwrap();
    assert!(out.contains("\"repo\":\"extra\""), "{out}");
    (dir, int.canonicalize().unwrap(), bare)
}

/// W4.b (D4): `merge_main {repo}` lands a solo extra repo's branch in its main (merged and
/// pushed to the bare remote); a non-solo one (origin off the owner's GitHub) pushes the branch
/// only, main untouched locally and on the remote, and the handover reads `branch_pushed`.
#[tokio::test]
async fn merge_main_repo_lands_a_solo_extra_and_pushes_a_non_solo_branch() {
    let r = main_rig();
    let (first_main, first, first_bare) =
        extra_with_int(&r, "shared", "https://dev.azure.com/org/proj/_git/shared").await;
    let (second_main, second, second_bare) = extra_with_int(&r, "solo", OWNER_URL).await;
    // A path that is not registered is refused.
    let e = error_of(&call_main_repo(&r, "auto", &r._tmp.path().join("nope")));
    assert!(e.contains("not a registered extra checkout"), "{e}");
    // D4: a checkout switched off the branch add_repo recorded is refused.
    git(&second, &["switch", "-q", "-c", "elsewhere"]);
    let e = error_of(&call_main_repo(&r, "auto", &second));
    assert!(
        e.contains("is on `elsewhere`, not `int` that add_repo recorded")
            && e.contains("back to `int` or call add_repo again"),
        "{e}"
    );
    assert!(!second_main.join("feature.txt").exists(), "nothing landed");
    git(&second, &["switch", "-q", "int"]);
    // Solo: merge + push main.
    let out = call_main_repo(&r, "auto", &second);
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("yes")),
        "{out}"
    );
    assert_eq!(
        git(&second_bare, &["rev-parse", "main"]),
        git(&second_main, &["rev-parse", "main"]),
        "origin main has the merge"
    );
    assert!(
        second_main.join("feature.txt").is_file(),
        "local main has the branch"
    );
    assert!(second.is_dir(), "the registered checkout stays");
    // Non-solo: the branch is pushed, main never.
    let local_main = git(&first_main, &["rev-parse", "main"]);
    let remote_main = git(&first_bare, &["rev-parse", "main"]);
    let out = call_main_repo(&r, "auto", &first);
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["branch_pushed"], true, "{out}");
    assert_eq!(v["branch"], "int", "{out}");
    assert_eq!(git(&first_main, &["rev-parse", "main"]), local_main);
    assert!(!first_main.join("feature.txt").exists());
    assert_eq!(git(&first_bare, &["rev-parse", "main"]), remote_main);
    assert_eq!(
        git(&first_bare, &["rev-parse", "int"]),
        git(&first, &["rev-parse", "int"]),
        "integration branch pushed"
    );
    // The task's own branch lands too; the handover lists every extra repo.
    assert!(call_main(&r, "auto").contains("\"merged\":true"));
    let h = handover(&r).await;
    let repos = h["repos"].as_array().unwrap_or_else(|| panic!("{h}"));
    let line = |root: &Path| {
        repos
            .iter()
            .filter_map(Value::as_str)
            .find(|l| l.starts_with(&root.display().to_string()))
            .unwrap_or_else(|| panic!("{h}"))
            .to_owned()
    };
    assert!(
        line(&first).ends_with("branch_pushed: open a PR: int"),
        "{h}"
    );
    assert!(line(&second).ends_with("landed (int)"), "{h}");
}

/// W4.b (D4): the task's own repo when non-solo (two authors): `merge_main` pushes the
/// integration branch, main stays put, and the handover reads `main = branch_pushed`.
#[tokio::test]
async fn merge_main_in_a_two_author_repo_pushes_the_branch_and_never_main() {
    let r = main_rig();
    let bare = with_origin(&r);
    git(
        &r.orch,
        &[
            "-c",
            "user.email=other@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "second author",
        ],
    );
    let (local_main, remote_main) = (
        git(&r.root, &["rev-parse", "main"]),
        git(&bare, &["rev-parse", "main"]),
    );
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["branch_pushed"], true, "{out}");
    assert_eq!(git(&r.root, &["rev-parse", "main"]), local_main);
    assert_eq!(git(&bare, &["rev-parse", "main"]), remote_main);
    assert_eq!(
        git(&bare, &["rev-parse", "orch"]),
        git(&r.orch, &["rev-parse", "HEAD"])
    );
    let h = handover(&r).await;
    assert_eq!(h["main"], "branch_pushed", "{h}");
    assert_eq!(h["pr"], "open a PR: orch", "{h}");
}

/// A child working in the extra checkout merges into that checkout's branch.
#[tokio::test]
async fn an_extra_checkout_childs_branch_merges_into_that_checkout() {
    let r = rig("accepted");
    let extra = r._tmp.path().join("extra");
    init_repo(&extra, "work");
    std::fs::write(extra.join("b.txt"), "b\n").unwrap();
    git(&extra, &["add", "b.txt"]);
    git(&extra, &["commit", "-q", "-m", "init"]);
    AddRepo
        .call(json!({"path": extra.to_string_lossy()}), &r.ctx())
        .await
        .unwrap();
    let wt = r._tmp.path().join("wt-extra");
    git(
        &extra,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            "coder-x",
            "HEAD",
        ],
    );
    r.commit(&wt, "c.txt", "c\n");
    notebook::on_spawn(
        &r.session,
        ORCH,
        &Spawn {
            name: "coder-x".into(),
            role: "coder".into(),
            profile: String::new(),
            model: String::new(),
            cwd: wt.to_string_lossy().into_owned(),
            branch: "coder-x".into(),
        },
    );
    let mut nb = notebook::load(&r.session);
    nb.items.push(notebook::Item {
        id: "X1".into(),
        status: "accepted".into(),
        owner_agent: "coder-x".into(),
        ..notebook::Item::default()
    });
    notebook::save(&r.session, &nb).unwrap();
    // D4 (#46): the checkout switched off the branch add_repo recorded: refused.
    git(&extra, &["switch", "-q", "-c", "other"]);
    let e = error_of(&r.merge("coder-x").await);
    assert!(
        e.contains("is on `other`, not `work` that add_repo recorded")
            && e.contains("back to `work` or call add_repo again"),
        "{e}"
    );
    assert!(!extra.join("c.txt").exists());
    assert_eq!(r.item("X1").status, "accepted");
    // add_repo again records `other`: the merge goes there.
    let v: Value = serde_json::from_str(
        &AddRepo
            .call(json!({"path": extra.to_string_lossy()}), &r.ctx())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["branch"], "other", "{v}");
    let out: Value = serde_json::from_str(&r.merge("coder-x").await).unwrap();
    assert_eq!(out["into"], "other", "{out}");
    assert!(extra.join("c.txt").exists());
    assert!(!r.orch.join("c.txt").exists());
    assert_eq!(r.item("X1").status, "merged");
}

/// D4 (#46): the own tree on a branch other than the task's `work_branch` is refused; on it the
/// merge runs.
#[tokio::test]
async fn merge_branch_refuses_an_own_tree_off_the_work_branch() {
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    let task = |branch: &str| {
        common::orchestrator_turn::write(
            &r.session,
            &common::orchestrator_turn::Task {
                phase: "implementing".into(),
                work_dir: r.orch.to_string_lossy().into_owned(),
                work_branch: branch.into(),
                ..Default::default()
            },
        )
        .unwrap();
    };
    // `int` exists: the tree was switched off it, not renamed (a rename follows the live name).
    git(&r.orch, &["branch", "int"]);
    task("int");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let e = error_of(&r.merge("coder-1").await);
    assert!(
        e.contains("is on `orch`, not the task's integration branch `int`"),
        "{e}"
    );
    assert!(e.ends_with(MERGE_TAG), "{e}");
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(r.item("W1").status, "accepted");
    task("orch");
    let v: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(
        (v["merged"].clone(), v["into"].clone()),
        (json!(true), json!("orch")),
        "{v}"
    );
}

/// repo-branch-rules D2: the integration branch renamed after spawn (`git branch -m`, the
/// recorded name gone): `merge_branch` merges into the live name, no "switch it back" refusal.
#[tokio::test]
async fn merge_branch_follows_a_renamed_integration_branch() {
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    common::orchestrator_turn::write(
        &r.session,
        &common::orchestrator_turn::Task {
            phase: "implementing".into(),
            work_dir: r.orch.to_string_lossy().into_owned(),
            work_branch: "orch".into(),
            ..Default::default()
        },
    )
    .unwrap();
    git(&r.orch, &["branch", "-m", "feature/orch"]);
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["into"].clone()),
        (json!(true), json!("feature/orch")),
        "{v}"
    );
    assert!(r.orch.join("src/x.rs").exists());
}

/// D4: no `work_branch` (the thread's repo already on a work branch): the first `plan` records
/// the cwd's branch as `into_branch`; a tree switched off it is refused, back on it merges.
#[tokio::test]
async fn merge_branch_without_a_work_branch_follows_the_recorded_into_branch() {
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    r.notebook(json!({"action": "plan", "items": [{"id": "W1"}]}))
        .await;
    assert_eq!(notebook::load(&r.session).into_branch, "orch");
    git(&r.orch, &["switch", "-q", "-c", "feature"]);
    let e = error_of(&r.merge("coder-1").await);
    assert!(
        e.contains("is on `feature`, not the task's integration branch `orch`"),
        "{e}"
    );
    assert!(!r.orch.join("src/x.rs").exists());
    git(&r.orch, &["switch", "-q", "orch"]);
    let v: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(v["into"], "orch", "{v}");
}

/// D4 (#18): a child that renamed its branch after spawn is merged under the new name, the
/// Notebook row follows it and cleanup removes the renamed branch. Run in a child process
/// (`--nocapture`, `HARNESS_LOG_LEVEL=info`) so the INFO line can be read.
#[tokio::test]
#[ignore]
async fn renamed_branch_probe_child() {
    if std::env::var("RENAMED_PROBE").is_err() {
        return;
    }
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    git(&r.child, &["branch", "-m", "coder-1-renamed"]);
    let v: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(
        (v["merged"].clone(), v["branch"].clone()),
        (json!(true), json!("coder-1-renamed")),
        "{v}"
    );
    assert!(r.orch.join("src/x.rs").exists());
    assert_eq!(r.item("W1").branch, "coder-1-renamed");
    let row = notebook::load(&r.session).agents.remove(0);
    assert_eq!(row.branch, "coder-1-renamed");
    assert_eq!(v["cleanup"], "removed", "{v}");
    assert_eq!(git(&r.root, &["branch", "--list", "coder-1-renamed"]), "");
    println!("probe ok");
}

#[test]
fn a_renamed_child_branch_merges_and_logs_renamed() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "merge::renamed_branch_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("RENAMED_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "info")
        .env_remove(common::worktree_gc::CLEANUP_ENV)
        .output()
        .unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        out.status.success() && stdout.contains("probe ok"),
        "{stdout}\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|l| l.contains("orchestrator: merge_branch renamed")
                && l.contains("\"old\":\"coder-1\"")
                && l.contains("\"new\":\"coder-1-renamed\"")),
        "{stderr}"
    );
}

// ---- merge_main (D3) ----

/// A repo on `main`, the integration worktree on branch `int` (one commit ahead), a task in
/// `turn.json` naming both, and one merged item W1.
fn main_rig() -> Rig {
    let r = rig("merged");
    // `rig` makes `orch` the orchestrator's branch: use it as the integration branch.
    r.commit(&r.orch, "feature.txt", "feature\n");
    common::orchestrator_turn::write(
        &r.session,
        &common::orchestrator_turn::Task {
            phase: "implementing".into(),
            work_dir: r.orch.to_string_lossy().into_owned(),
            work_branch: "orch".into(),
            ..Default::default()
        },
    )
    .unwrap();
    r
}

/// Every `merge_main` / `approved_merge` call holds the binary-wide main-only lock: it reads the
/// process-wide approval env, and a main-only land must never run beside a test with the seam on
/// (reviewer W5/R1 D1).
fn call_main(r: &Rig, mode: &str) -> String {
    let _g = crate::main_only_lock();
    unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) };
    merge::merge_main(&r.ctx(), mode, None).unwrap()
}

/// `merge_main {repo}` under the same lock.
fn call_main_repo(r: &Rig, mode: &str, repo: &Path) -> String {
    let _g = crate::main_only_lock();
    unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) };
    merge::merge_main(&r.ctx(), mode, Some(&repo.to_string_lossy())).unwrap()
}

/// The turn-start approved merge (`run.rs`) with `approved` as the bot's env.
fn call_approved(r: &Rig, approved: Option<&str>) -> Option<String> {
    let _g = crate::main_only_lock();
    match approved {
        Some(v) => unsafe { std::env::set_var(merge::MERGE_APPROVED_ENV, v) },
        None => unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) },
    }
    let out = merge::approved_merge(&r.ctx());
    unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) };
    out
}

fn orch_json(r: &Rig, name: &str) -> Option<Value> {
    let text = std::fs::read_to_string(r.session.join("orchestrator").join(name)).ok()?;
    serde_json::from_str(&text).ok()
}

fn approval(head: &str) -> String {
    format!("orch@{head}")
}

/// D1: a forged `merge_approved.json` (no env) never approves.
#[tokio::test]
async fn merge_main_ignores_a_forged_approval_file() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    std::fs::write(
        r.session.join("orchestrator/merge_approved.json"),
        json!({"branch": "orch", "head": head, "ts": "t"}).to_string(),
    )
    .unwrap();
    let out = call_main(&r, "ask");
    assert!(out.contains("is ready"), "{out}");
    assert_eq!(call_approved(&r, None), None);
    assert!(r.orch.exists());
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

#[tokio::test]
async fn merge_main_never_refuses_and_the_handover_hands_the_branch_to_the_owner() {
    let r = main_rig();
    let e = error_of(&call_main(&r, "never"));
    assert!(e.starts_with("[BLOCKED] merge_main:"), "{e}");
    assert!(
        e.contains("merge_main = never") && e.contains("`orch`"),
        "{e}"
    );
    // merge:main_owner: only the owner lands main, so the orchestrator raises a capability gap.
    assert!(
        e.contains("authorized: [owner]; next: capability_gap: no role may do `merge:main_owner`"),
        "{e}"
    );
    assert!(e.ends_with(MERGE_TAG), "{e}");
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
    let out = r.notebook(json!({"action": "handover"})).await;
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (v["main"].as_str(), v["branch"].as_str()),
        (Some("owner"), Some("orch")),
        "{out}"
    );
    assert_eq!(v["items"], json!(["W1 handed_to_owner"]), "{out}");
}

/// W1-a: `ask` records `{branch, head, asked_at}` and tells the LLM to end its turn: no gate
/// line, no wait, main untouched.
#[tokio::test]
async fn merge_main_ask_writes_the_request_and_tells_the_llm_to_end_the_turn() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let out = call_main(&r, "ask");
    assert!(!out.contains("SAENGHARNESS_GATE {"), "{out}");
    assert_eq!(
        out,
        format!(
            "merge_main: orch is ready ({}); the bot posts the owner's merge card after this turn. End your turn now with a short status: no SAENGHARNESS_GATE line, no notebook handover. When the owner clicks merge, your next turn starts with the merge result.",
            &head[..8]
        )
    );
    let req = orch_json(&r, "merge_request.json").unwrap();
    assert_eq!(
        (req["branch"].as_str(), req["head"].as_str()),
        (Some("orch"), Some(head.as_str()))
    );
    let now = chrono::Utc::now().timestamp_millis();
    let at = req["asked_at"]
        .as_i64()
        .unwrap_or_else(|| panic!("asked_at: {req}"));
    assert!((now - 60_000..=now).contains(&at), "{req}");
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "main"]),
        "1",
        "main untouched"
    );
}

/// W1-a: with `tool:merge_main` listed and an attended turn the tool still opens no in-turn card.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn merge_main_tool_never_asks_in_turn_even_when_listed_and_attended() {
    let r = main_rig();
    let out = {
        let _g = crate::main_only_lock();
        unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) };
        unsafe { std::env::set_var(merge::MERGE_MAIN_ENV, "ask") };
        let (s, _events) = crate::approval::settings(&["tool:merge_main"]);
        let _reg = harness::approval::open(&r.session, s, "orchestrator", "orchestrator");
        let out = harness::tools::merge::MergeMain
            .call(json!({}), &r.ctx())
            .await
            .unwrap();
        unsafe { std::env::remove_var(merge::MERGE_MAIN_ENV) };
        out
    };
    assert!(
        out.contains("is ready") && !out.contains("SAENGHARNESS_GATE {"),
        "{out}"
    );
    assert!(
        !common::approval::dir(&r.session).exists(),
        "no approvals/ request"
    );
    assert!(orch_json(&r, "merge_request.json").is_some());
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

/// W1-b: the next turn starts with the merge: the block holds the approval and the land result.
#[tokio::test]
async fn approved_merge_lands_the_branch_before_the_first_step() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(
        block.starts_with(
            "<system>[merge_main ran on the owner's approval] approved by owner, asked "
        ) && block.ends_with("</system>"),
        "{block}"
    );
    assert!(
        block.contains(&format!("branch orch, approved head {head}"))
            && block.contains(", waited "),
        "{block}"
    );
    assert!(block.contains("\"merged\":true"), "{block}");
    let parents = git(&r.root, &["rev-list", "--parents", "-n", "1", "main"]);
    assert_eq!(
        parents.split(' ').count(),
        3,
        "--no-ff merge commit: {parents}"
    );
    assert!(r.root.join("feature.txt").is_file());
    assert!(!r.orch.exists(), "worktree removed");
    assert_eq!(
        git(&r.root, &["branch", "--list", "orch"]),
        "",
        "branch removed"
    );
    assert!(orch_json(&r, "merge_done.json").is_some());
    assert!(
        orch_json(&r, "merge_request.json").is_none(),
        "request deleted"
    );
    let task = common::orchestrator_turn::read(&r.session).unwrap();
    assert_eq!(
        (task.work_dir.as_str(), task.work_branch.as_str()),
        ("", "")
    );
}

/// W1-b, run level: an orchestrator turn with the env approval merges before the first step and
/// its first user message carries the approval and the land result.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn the_first_user_message_of_the_turn_carries_the_merge_block() {
    use harness::agent::{self, Runner, Turn};
    use harness::run::LlmRunner;
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    let (base, _mock) = crate::agent_loop::serve(vec![crate::agent_loop::text_reply("ok")]).await;
    let mut runner = LlmRunner::new(
        crate::agent_loop::connect_to(&base),
        Vec::new(),
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    let agent = agent::resolve("orchestrator", None).unwrap();
    let state = {
        let _g = crate::main_only_lock();
        unsafe { std::env::set_var(merge::MERGE_APPROVED_ENV, approval(&head)) };
        let state = runner
            .run(
                Turn {
                    agent: &agent,
                    prompt: "go on",
                    previous: None,
                    cwd: &r.root,
                    session_dir: &r.session,
                    read_allow: &[],
                    read_allow_all: true,
                },
                &mut crate::agent_loop::TestHost::default(),
            )
            .await
            .unwrap();
        unsafe { std::env::remove_var(merge::MERGE_APPROVED_ENV) };
        state
    };
    let first = state
        .messages
        .iter()
        .find_map(|m| match m {
            common::llm::Message::User(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        first.starts_with(
            "<system>[merge_main ran on the owner's approval] approved by owner, asked "
        ) && first.contains("\"merged\":true")
            && first.ends_with("go on"),
        "{first}"
    );
    assert!(r.root.join("feature.txt").is_file());
    assert!(orch_json(&r, "merge_request.json").is_none());
}

/// W1-c: main moved while the card waited: the catch-up merges it and the approval still holds.
#[tokio::test]
async fn approved_merge_still_lands_when_main_moved_after_the_ask() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    r.commit(&r.root, "other.txt", "other\n");
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(block.contains("\"merged\":true"), "{block}");
    assert!(r.root.join("other.txt").is_file() && r.root.join("feature.txt").is_file());
    assert!(orch_json(&r, "merge_request.json").is_none());
}

/// No request (nothing asked) or no env (a pending card): no block, no git write.
#[tokio::test]
async fn approved_merge_without_an_env_or_a_request_does_nothing() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    assert_eq!(
        call_approved(&r, Some(&approval(&head))),
        None,
        "no request"
    );
    call_main(&r, "ask");
    assert_eq!(call_approved(&r, None), None, "pending card");
    assert!(
        orch_json(&r, "merge_request.json").is_some(),
        "request kept"
    );
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

/// Write the bot's `keep branch` record for the rig's branch at `head`.
fn write_declined(r: &Rig, head: &str) {
    std::fs::create_dir_all(r.session.join("orchestrator")).unwrap();
    std::fs::write(
        r.session.join("orchestrator/merge_declined.json"),
        json!({"branch": "orch", "head": head, "at": 1_700_000_000_000_i64}).to_string(),
    )
    .unwrap();
}

/// G5: `keep branch` shows once in the resumed turn, then the next call is silent.
#[tokio::test]
async fn a_declined_file_yields_the_declined_block_once() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    write_declined(&r, &head);
    let block = call_approved(&r, None).expect("a declined block");
    assert_eq!(
        block,
        format!(
            "<system>[merge_main declined] the owner chose keep branch for orch@{} at 2023-11-14T22:13:20Z: main is untouched; hand over and name the branch for the owner.</system>",
            &head[..8]
        )
    );
    assert_eq!(call_approved(&r, None), None, "shown once");
    assert!(orch_json(&r, "merge_declined.json").is_none());
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

/// Declined wins over a matching env: no merge, the declined block.
#[tokio::test]
async fn a_declined_file_with_a_matching_env_does_not_merge() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    write_declined(&r, &head);
    let block = call_approved(&r, Some(&approval(&head))).expect("a declined block");
    assert!(
        block.starts_with("<system>[merge_main declined]"),
        "{block}"
    );
    assert!(r.orch.exists(), "branch kept");
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

/// The bot archives these when the task closes: the declined record is one of them.
#[test]
fn merge_files_hold_the_declined_record() {
    assert_eq!(merge::MERGE_FILES.len(), 4);
    assert!(merge::MERGE_FILES.contains(&"merge_declined.json"));
}

/// An approval for another head never merges; the request is deleted.
#[tokio::test]
async fn approved_merge_with_the_wrong_head_is_stale() {
    let r = main_rig();
    call_main(&r, "ask");
    let block = call_approved(&r, Some("orch@0000000000000000000000000000000000000000")).unwrap();
    assert!(
        block.contains("[merge_main not run] the approval was for orch@0000"),
        "{block}"
    );
    assert!(
        block.contains("call merge_main again (a new card)"),
        "{block}"
    );
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "main"]),
        "1",
        "main untouched"
    );
    assert!(r.orch.exists());
    assert!(orch_json(&r, "merge_request.json").is_none());
}

/// Re-exec target of `a_stale_or_orphan_approval_logs_a_warn`: no-op unless `STALE_PROBE` is set.
/// W1-d: a commit on the branch after the ask is stale (no merge, request deleted); an env
/// approval with no request logs too.
#[test]
#[ignore]
fn stale_approval_probe_child() {
    if std::env::var("STALE_PROBE").is_err() {
        return;
    }
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    r.commit(&r.orch, "later.txt", "later\n");
    let now = git(&r.orch, &["rev-parse", "HEAD"]);
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(
        block.starts_with("<system>[merge_main not run] the approval was for "),
        "{block}"
    );
    assert!(
        block.contains(&format!("orch@{head}")) && block.contains(&now),
        "{block}"
    );
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "main"]),
        "1",
        "no merge"
    );
    assert!(
        orch_json(&r, "merge_request.json").is_none(),
        "request deleted"
    );
    assert_eq!(call_approved(&r, Some(&approval(&head))), None);
    println!("probe ok");
}

#[test]
fn a_stale_or_orphan_approval_logs_a_warn() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "merge::stale_approval_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("STALE_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "debug")
        .output()
        .unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        out.status.success() && stdout.contains("probe ok"),
        "{stdout}\n{stderr}"
    );
    for msg in [
        "orchestrator: merge approval stale",
        "orchestrator: merge approval without a request",
    ] {
        assert!(stderr.lines().any(|l| l.contains(msg)), "{msg}: {stderr}");
    }
}

/// A `pre-merge-commit` hook in the main repo makes the step-3 `git merge --no-ff` fail (the
/// step-1 catch-up is a no-op, so it never fires there). `None` removes it.
fn merge_hook(r: &Rig, fail: bool) {
    let hook = r.root.join(".git/hooks/pre-merge-commit");
    if !fail {
        let _ = std::fs::remove_file(&hook);
        return;
    }
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho blocked by test hook >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

async fn handover(r: &Rig) -> Value {
    let out = r.notebook(json!({"action": "handover"})).await;
    serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"))
}

#[tokio::test]
async fn merge_main_failed_merge_reads_main_failed_in_the_handover() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    merge_hook(&r, true);
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(
        block.contains("[merge_main ran on the owner's approval]") && block.contains("failed"),
        "{block}"
    );
    assert_eq!(
        orch_json(&r, "merge_failed.json").unwrap()["branch"],
        "orch"
    );
    assert!(orch_json(&r, "merge_done.json").is_none());
    assert!(
        orch_json(&r, "merge_request.json").is_none(),
        "request deleted"
    );
    let v = handover(&r).await;
    assert_eq!(
        (v["main"].as_str(), v["branch"].as_str()),
        (Some("failed"), Some("orch")),
        "{v}"
    );
    assert_eq!(v["items"], json!(["W1 handed_to_owner"]), "{v}");
}

#[tokio::test]
async fn merge_main_failed_then_successful_run_reads_merged() {
    let r = main_rig();
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    merge_hook(&r, true);
    call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(orch_json(&r, "merge_failed.json").is_some());
    merge_hook(&r, false);
    call_main(&r, "ask");
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(block.contains("\"merged\":true"), "{block}");
    let v = handover(&r).await;
    assert_eq!(v["main"], "merged", "{v}");
}

/// A catch-up conflict at turn start is reported in the block; nothing merged.
#[tokio::test]
async fn approved_merge_reports_a_catch_up_conflict() {
    let r = main_rig();
    r.commit(&r.orch, "a.txt", "orch\n");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    call_main(&r, "ask");
    r.commit(&r.root, "a.txt", "main\n");
    let block = call_approved(&r, Some(&approval(&head))).expect("a block");
    assert!(
        block.contains("conflicts") && block.contains("a.txt"),
        "{block}"
    );
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "main"]),
        "2",
        "main untouched"
    );
    assert!(orch_json(&r, "merge_request.json").is_none());
}

#[tokio::test]
async fn merge_main_auto_merges_at_once_and_the_handover_reads_merged() {
    let r = main_rig();
    let out = call_main(&r, "auto");
    assert!(out.contains("\"merged\":true"), "{out}");
    assert!(r.root.join("feature.txt").is_file());
    let h = r.notebook(json!({"action": "handover"})).await;
    let v: Value = serde_json::from_str(&h).unwrap();
    assert_eq!(v["main"], "merged", "{h}");
    assert_eq!(v["items"], json!(["W1 merged_main"]), "{h}");
}

/// D6: a `.worktreeinclude` `dir/` link in the integration worktree is unlinked before
/// `git worktree remove`: the worktree goes, main's linked dir keeps its contents.
#[tokio::test]
async fn merge_main_unlinks_include_links_before_removing_the_worktree() {
    let r = main_rig();
    let exclude = r.root.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "deps/\n.worktreeinclude\n").unwrap();
    std::fs::write(r.root.join(".worktreeinclude"), "deps/\n").unwrap();
    std::fs::create_dir_all(r.root.join("deps/pkg")).unwrap();
    std::fs::write(r.root.join("deps/pkg/index.js"), "x\n").unwrap();
    let linked = common::worktree_include::copy_includes(&r.root, &r.orch).unwrap();
    assert_eq!(linked, vec!["deps/".to_owned()]);
    assert!(r.orch.join("deps/pkg/index.js").is_file(), "link resolves");
    let out = call_main(&r, "auto");
    assert!(out.contains("\"merged\":true"), "{out}");
    assert!(out.contains("\"cleanup\":[]"), "{out}");
    assert!(!r.orch.exists(), "worktree removed");
    assert!(
        r.root.join("deps/pkg/index.js").is_file(),
        "main's linked dir survives"
    );
}

#[tokio::test]
async fn merge_main_catches_up_when_main_moved() {
    let r = main_rig();
    r.commit(&r.root, "other.txt", "other\n");
    let out = call_main(&r, "auto");
    assert!(out.contains("\"merged\":true"), "{out}");
    assert!(r.root.join("other.txt").is_file() && r.root.join("feature.txt").is_file());
}

#[tokio::test]
async fn merge_main_catch_up_conflict_is_aborted_and_names_the_files() {
    let r = main_rig();
    r.commit(&r.orch, "a.txt", "orch\n");
    r.commit(&r.root, "a.txt", "main\n");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("conflicts") && e.contains("a.txt"), "{e}");
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&r.orch, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "main"]),
        "2",
        "main untouched"
    );
}

/// `main_rig` plus a bare `origin` that main tracks; `orch` is pushed too (a remote branch).
fn with_origin(r: &Rig) -> PathBuf {
    let bare = add_origin(&r.root, OWNER_URL);
    git(&r.root, &["push", "-q", "-u", "origin", "main"]);
    git(&r.root, &["push", "-q", "origin", "orch"]);
    bare
}

/// A solo origin URL (`rule_hook::not_solo_reasons` reads the fetch URL); pushes go to the bare
/// fixture through `pushurl`.
const OWNER_URL: &str = "https://github.com/sunveloper/fixture";

/// A bare repo beside `repo` as its `origin`: fetch URL `url`, push URL the bare path.
fn add_origin(repo: &Path, url: &str) -> PathBuf {
    let name = format!("{}-origin.git", repo.file_name().unwrap().to_string_lossy());
    let bare = repo.parent().unwrap().join(name);
    git(
        repo.parent().unwrap(),
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    git(repo, &["remote", "add", "origin", url]);
    git(
        repo,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            bare.to_str().unwrap(),
        ],
    );
    bare
}

#[tokio::test]
async fn merge_main_pushes_to_the_upstream_and_deletes_the_remote_branch() {
    let r = main_rig();
    let bare = with_origin(&r);
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("yes")),
        "{out}"
    );
    assert_eq!(v["main_check"], "ok", "{out}");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&r.root, &["rev-parse", "main"]),
        "origin main has the merge"
    );
    assert_eq!(
        git(&bare, &["branch", "--list", "orch"]),
        "",
        "remote branch deleted"
    );
    assert!(!r.orch.exists());
}

/// repo-branch-rules D2: the integration branch renamed after spawn (`git branch -m`): `merge_main`
/// lands and pushes the live name, then deletes that remote branch.
#[tokio::test]
async fn merge_main_lands_and_pushes_a_renamed_integration_branch() {
    let r = main_rig();
    let bare = add_origin(&r.root, OWNER_URL);
    git(&r.root, &["push", "-q", "-u", "origin", "main"]);
    git(&r.orch, &["branch", "-m", "feature/orch"]);
    git(&r.root, &["push", "-q", "origin", "feature/orch"]);
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("yes")),
        "{out}"
    );
    assert!(r.root.join("feature.txt").is_file());
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&r.root, &["rev-parse", "main"]),
        "origin main has the merge"
    );
    assert_eq!(git(&bare, &["branch", "--list", "feature/orch"]), "");
    assert_eq!(git(&r.root, &["branch", "--list", "feature/orch"]), "");
}

#[tokio::test]
async fn merge_main_without_an_upstream_merges_and_does_not_push() {
    let r = main_rig();
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("no upstream")),
        "{out}"
    );
    assert_eq!(v["main_check"], "ok", "{out}");
    assert!(r.root.join("feature.txt").is_file());
}

#[tokio::test]
async fn merge_main_push_rejected_by_a_hook_reads_merged_unpushed_and_keeps_main() {
    let r = main_rig();
    let bare = with_origin(&r);
    let origin_main = git(&bare, &["rev-parse", "main"]);
    let hook = r.root.join(".git/hooks/pre-push");
    std::fs::write(&hook, "#!/bin/sh\necho rejected-by-test >&2\nexit 1\n").unwrap();
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["merged_unpushed"], true, "{out}");
    assert!(
        v["push_error"]
            .as_str()
            .unwrap()
            .contains("rejected-by-test"),
        "{out}"
    );
    assert!(
        r.root.join("feature.txt").is_file(),
        "local main keeps the merge"
    );
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        origin_main,
        "origin untouched"
    );
    let h = r.notebook(json!({"action": "handover"})).await;
    let v: Value = serde_json::from_str(&h).unwrap();
    assert_eq!(v["main"], "merged_unpushed", "{h}");
}

/// A `pre-push` hook in the main repo that, on its first run only, sets `refs/heads/main` to
/// `target`: the push already resolved main, so origin gets the merge and local main moves.
fn move_main_once_on_push(r: &Rig, target: &str) {
    let marker = r._tmp.path().join("moved.marker");
    let marker = marker.to_string_lossy().replace('\\', "/");
    let hook = r.root.join(".git/hooks/pre-push");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ -e '{marker}' ] && exit 0\n: > '{marker}'\ngit update-ref refs/heads/main {target}\nexit 0\n"
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn merge_main_puts_a_main_moved_back_after_the_push_forward_again() {
    let r = main_rig();
    let bare = with_origin(&r);
    let pre = git(&r.root, &["rev-parse", "main"]);
    move_main_once_on_push(&r, &pre);
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["merged"], true, "{out}");
    assert_eq!(v["main_check"], "restored", "{out}");
    let merge = v["main_head"].as_str().unwrap();
    assert_eq!(git(&r.root, &["rev-parse", "main"]), merge, "local main");
    assert_eq!(git(&bare, &["rev-parse", "main"]), merge, "origin main");
    assert_eq!(
        git(&r.root, &["status", "--porcelain"]),
        "",
        "clean checkout"
    );
    assert_eq!(
        orch_json(&r, "merge_done.json").unwrap()["main_check"],
        "restored"
    );
}

#[tokio::test]
async fn merge_main_restores_main_when_only_the_second_push_fails() {
    let r = main_rig();
    let bare = with_origin(&r);
    let pre = git(&r.root, &["rev-parse", "main"]);
    move_main_once_on_push(&r, &pre);
    // First run moves main back and passes; every later run (the second push) fails.
    let hook = r.root.join(".git/hooks/pre-push");
    let moving = std::fs::read_to_string(&hook)
        .unwrap()
        .replace("&& exit 0", "&& { echo second-push-rejected >&2; exit 1; }");
    std::fs::write(&hook, moving).unwrap();
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["main_check"], "restored", "{out}");
    assert_eq!(
        git(&r.root, &["rev-parse", "main"]),
        v["main_head"].as_str().unwrap()
    );
    assert!(
        v["main_push_error"]
            .as_str()
            .unwrap()
            .contains("second-push-rejected"),
        "{out}"
    );
    assert!(!v["next"].as_str().unwrap().contains("update-ref"), "{out}");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        v["main_head"].as_str().unwrap(),
        "the first push already gave origin the merge"
    );
}

#[tokio::test]
async fn merge_main_reports_a_main_moved_elsewhere_and_does_not_force_it() {
    let r = main_rig();
    with_origin(&r);
    let pre = git(&r.root, &["rev-parse", "main"]);
    let tree = git(&r.root, &["rev-parse", "main^{tree}"]);
    let side = git(
        &r.root,
        &["commit-tree", &tree, "-p", &pre, "-m", "elsewhere"],
    );
    move_main_once_on_push(&r, &side);
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["main_check"], "moved", "{out}");
    assert_eq!(
        git(&r.root, &["rev-parse", "main"]),
        side,
        "main left alone"
    );
    assert!(
        v["next"].as_str().unwrap().contains("git update-ref"),
        "{out}"
    );
    assert_eq!(
        orch_json(&r, "merge_done.json").unwrap()["main_check"],
        "moved"
    );
}

#[tokio::test]
async fn merge_main_preconditions_refuse() {
    // Dirty main checkout (tracked file).
    let r = main_rig();
    std::fs::write(r.root.join("a.txt"), "dirty\n").unwrap();
    let e = error_of(&call_main(&r, "auto"));
    assert!(
        e.contains("main checkout") && e.contains("uncommitted"),
        "{e}"
    );
    git(&r.root, &["checkout", "--", "a.txt"]);
    // Dirty integration tree.
    std::fs::write(r.orch.join("a.txt"), "dirty\n").unwrap();
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("integration tree has uncommitted"), "{e}");
    git(&r.orch, &["checkout", "--", "a.txt"]);
    // Main checkout on a work branch.
    git(&r.root, &["checkout", "-q", "-b", "work"]);
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("not on main/master"), "{e}");
    git(&r.root, &["checkout", "-q", "main"]);
    // An open item.
    let mut nb = notebook::load(&r.session);
    nb.items[0].status = "working".into();
    notebook::save(&r.session, &nb).unwrap();
    let e = error_of(&call_main(&r, "auto"));
    assert!(
        e.contains("merged or closed first") && e.contains("W1"),
        "{e}"
    );
    // A design without a passed drift review.
    nb.items[0].status = "merged".into();
    notebook::save(&r.session, &nb).unwrap();
    let mut task = common::orchestrator_turn::read(&r.session).unwrap();
    task.base_sha = git(&r.root, &["rev-parse", "HEAD"]);
    common::orchestrator_turn::write(&r.session, &task).unwrap();
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("drift review"), "{e}");
    assert_eq!(git(&r.root, &["rev-list", "--count", "main"]), "1");
}

/// P3: a child tree that is dirty after the merge (a `post-merge` hook writes into it) is merged
/// but kept, and its row stays open.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_child_dirty_after_the_merge_is_merged_and_kept() {
    let _g = cleanup_lock();
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    let hook = r.root.join(".git/hooks/post-merge");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let left = r
        .child
        .join("left.txt")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(&hook, format!("#!/bin/sh\necho x > '{left}'\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let v: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(v["merged"], true, "{v}");
    assert_eq!(v["cleanup"], "kept: dirty", "{v}");
    assert!(r.child.join("left.txt").exists());
    let row = notebook::load(&r.session).agents.remove(0);
    assert_ne!(row.status, "closed");
    assert!(!row.cwd.is_empty());
}

fn long_child() -> tokio::process::Child {
    let (program, args) = if cfg!(windows) {
        ("cmd", ["/c", "ping -n 30 -w 1000 127.0.0.1 >nul"])
    } else {
        ("sh", ["-c", "sleep 30"])
    };
    tokio::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

/// P3: a merge under a running child of this session whose working dir is the target tree (no
/// `cwd` in its meta = the parent's) is refused and nothing is merged; once it ends, it merges.
#[tokio::test]
async fn merge_branch_is_refused_while_another_child_runs_in_the_target_tree() {
    let r = rig("accepted");
    r.commit(&r.child, "src/x.rs", "x\n");
    let name = "reviewer-p3-merge";
    let dir = harness::tools::agents::agents_dir(&r.session).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("agent.json"),
        r#"{"description":"d","model":"m","agent":"reviewer"}"#,
    )
    .unwrap();
    let registry = harness::tools::background::global();
    let id = registry.adopt(
        "agent reviewer",
        long_child(),
        Some(harness::tools::background::AgentTask {
            name: name.into(),
            session_file: dir.join("main.json"),
            events_file: dir.join("events.jsonl"),
            notebook: None,
            brief: None,
        }),
    );
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let e = error_of(&r.merge("coder-1").await);
    registry.stop(&id).await.unwrap();
    assert!(
        e.starts_with(&format!("merge_branch refused: {name} still run in ")),
        "{e}"
    );
    assert!(
        e.ends_with(&format!(
            "; wait for them with task_output, then merge. Nothing was merged. {MERGE_TAG}"
        )),
        "{e}"
    );
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(r.item("W1").status, "accepted");
    assert!(r.child.exists());
    let v: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(v["merged"], true, "{v}");
}

#[tokio::test]
async fn merge_branch_conflict_tells_the_coder_to_merge_not_rebase() {
    let r = rig("accepted");
    r.commit(&r.child, "a.txt", "child\n");
    r.commit(&r.orch, "a.txt", "orch\n");
    let e = error_of(&r.merge("coder-1").await);
    assert!(
        e.contains("to run `git merge orch` in its worktree, resolve a.txt, and commit; then re-review and merge again."),
        "{e}"
    );
    assert!(!e.contains("rebase"), "{e}");
}

// main-only repos (design main-only-repos D6): the child never commits, so `merge_branch` applies
// its uncommitted diff (vs the row's `base_tree`) into the integration tree as uncommitted changes,
// and a conflict restores that tree exactly. The flag comes from `shell_guard::main_only_for_test`.

/// `rig` with coder-1's `base_tree` recorded, as a main-only spawn does (design D4).
fn main_only_rig(status: &str) -> Rig {
    let r = rig(status);
    let base = common::process::snapshot_tree(&r.orch).unwrap();
    notebook::set_base_tree(&r.session, "coder-1", &base);
    r
}

fn write(dir: &Path, rel: &str, text: &str) {
    std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
    std::fs::write(dir.join(rel), text).unwrap();
}

/// A second child `name`: its worktree cut from the integration HEAD, item `item` accepted, its
/// `base_tree` recorded. `seeded` = it starts from the integration tree's pending changes (design
/// D4, [`harness::tools::worktree::seed_pending`]); else from HEAD alone, as a child spawned before
/// the earlier items merged. Returns `(worktree, base tree)`.
fn add_child(r: &Rig, name: &str, item: &str, seeded: bool) -> (PathBuf, String) {
    let wt = r.root.parent().unwrap().join(format!("wt-{name}"));
    git(
        &r.root,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            name,
            "HEAD",
        ],
    );
    let base = if seeded {
        harness::tools::worktree::seed_pending(name, &r.orch, &wt).unwrap()
    } else {
        common::process::snapshot_tree(&r.orch).unwrap()
    };
    notebook::on_spawn(
        &r.session,
        ORCH,
        &Spawn {
            name: name.into(),
            role: "coder".into(),
            profile: String::new(),
            model: String::new(),
            cwd: wt.to_string_lossy().into_owned(),
            branch: name.into(),
        },
    );
    let mut nb: Notebook = notebook::load(&r.session);
    nb.items.push(notebook::Item {
        id: item.into(),
        status: "accepted".into(),
        owner_agent: name.into(),
        ..notebook::Item::default()
    });
    notebook::save(&r.session, &nb).unwrap();
    notebook::set_base_tree(&r.session, name, &base);
    (wt, base)
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_applies_a_childs_uncommitted_diff_and_keeps_it_unstaged() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    write(&r.child, "src/login.rs", "fn login() {}\n");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(v["merged"], true, "{out}");
    assert_eq!(v["mode"], "patch", "{out}");
    assert_eq!(v["into"], "orch", "{out}");
    assert_eq!(v["items"], json!(["W1"]), "{out}");
    assert_eq!(v["files"], json!(["src/login.rs"]), "{out}");
    assert_eq!(v["cleanup"], "removed", "{out}");
    // No commit and no ref move: the change sits in the integration worktree only.
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/login.rs")).unwrap(),
        "fn login() {}\n"
    );
    assert_eq!(
        git(&r.orch, &["status", "--porcelain", "--untracked-files=all"]),
        "?? src/login.rs"
    );
    assert_eq!(git(&r.orch, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(r.item("W1").status, "merged");
    // A main-only child never commits: once its diff landed its worktree is scratch.
    assert!(!r.child.exists());
    assert_eq!(git(&r.root, &["branch", "--list", "coder-1"]), "");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merges_two_children_in_sequence_from_a_seeded_base() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    write(&r.child, "src/a.rs", "a\n");
    let first: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(first["merged"], true, "{first}");
    // The next child starts from the integration tree, so its diff carries neither the earlier
    // item's file nor a deletion of it.
    let (child2, base) = add_child(&r, "coder-2", "W2", true);
    assert_eq!(base, common::process::snapshot_tree(&r.orch).unwrap());
    write(&child2, "src/b.rs", "b\n");
    let out = r.merge("coder-2").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(v["files"], json!(["src/b.rs"]), "{out}");
    assert_eq!(
        git(&r.orch, &["status", "--porcelain", "--untracked-files=all"]),
        "?? src/a.rs\n?? src/b.rs",
        "both items are uncommitted in the integration tree"
    );
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/a.rs")).unwrap(),
        "a\n"
    );
    assert_eq!(r.item("W1").status, "merged");
    assert_eq!(r.item("W2").status, "merged");
    assert_eq!(git(&r.orch, &["rev-list", "--count", "HEAD"]), "1");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_conflicting_main_only_patch_restores_the_integration_tree_exactly() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    // Both children were spawned before either merged: coder-2 does not have coder-1's file.
    let (child2, spawned_base) = add_child(&r, "coder-2", "W2", false);
    let _mo = main_only_seam();
    write(&r.child, "src/x.rs", "one\n");
    let first: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(first["merged"], true, "{first}");
    let pre = common::process::snapshot_tree(&r.orch).unwrap();
    assert_ne!(pre, spawned_base, "the integration tree moved");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    write(&child2, "src/x.rs", "two\n");
    write(&child2, "src/y.rs", "y\n");
    let e = error_of(&r.merge("coder-2").await);
    // Back to `pre` exactly: the earlier item's file kept, nothing added, nothing staged.
    assert_eq!(common::process::snapshot_tree(&r.orch).unwrap(), pre, "{e}");
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/x.rs")).unwrap(),
        "one\n"
    );
    assert!(!r.orch.join("src/y.rs").exists(), "{e}");
    assert_eq!(git(&r.orch, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(
        git(&r.orch, &["diff", "--name-only", "--diff-filter=U"]),
        ""
    );
    // The item reads conflict, and the result names the files and the revision line.
    assert_eq!(r.item("W2").status, "conflict");
    assert!(e.contains("src/x.rs"), "{e}");
    assert!(
        e.contains(&format!(
            "revision: in your worktree run `git diff --binary {spawned_base} {pre} | git apply --3way`"
        )),
        "{e}"
    );
    // That revision diffs from the integration snapshot it has to catch up with.
    assert_eq!(
        notebook::agent_base_tree(&r.session, "coder-2").as_deref(),
        Some(pre.as_str())
    );
    assert!(child2.exists(), "a conflicted child keeps its worktree");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn an_empty_main_only_child_is_refused_as_merge_empty() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    let out = r.merge("coder-1").await;
    let e = error_of(&out);
    assert!(
        e.starts_with("[BLOCKED] merge_branch: coder-1 left no change against its base tree "),
        "{e}"
    );
    assert!(e.contains("(merge:empty)"), "{e}");
    // Design role-guidebook D3: `merge:empty` routes to the child (a revision), not a gap.
    assert!(
        e.ends_with("Nothing was merged. authorized: [coder]; next: delegate. For new work: agent {agent: \"coder\", cwd: \"new\", brief: {work_item, kind: \"new\", goal, files: {read, write}, acceptance, report}}. [guard: merge]"),
        "{e}"
    );
    assert_eq!(git(&r.orch, &["status", "--porcelain"]), "");
    assert_eq!(r.item("W1").status, "accepted");
    assert!(r.child.exists());
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_unstages_only_the_patch_paths_and_keeps_an_earlier_staged_one() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    // A change the orchestrator staged before the merge (design D6 step 3 resets the patch paths).
    write(&r.orch, "notes.txt", "mine\n");
    git(&r.orch, &["add", "notes.txt"]);
    write(&r.child, "src/x.rs", "x\n");
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(v["merged"], true, "{out}");
    assert_eq!(v["files"], json!(["src/x.rs"]), "{out}");
    // The merged path is unstaged and stays in the worktree; the earlier staged path is untouched.
    assert_eq!(
        git(&r.orch, &["diff", "--cached", "--name-only"]),
        "notes.txt"
    );
    let status = git(&r.orch, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.contains("A  notes.txt"), "{status}");
    assert!(status.contains("?? src/x.rs"), "{status}");
}

/// The conflict restore unstages the patch's own paths only: a path the integration tree had
/// staged before the merge stays staged, and the tree goes back to `pre` exactly.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_conflicting_main_only_patch_keeps_an_earlier_staged_path_staged() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    // A change the orchestrator staged before the merge; the seeded child holds it too, so no
    // patch of this test names it.
    write(&r.orch, "notes.txt", "mine\n");
    git(&r.orch, &["add", "notes.txt"]);
    let (child2, _spawned_base) = add_child(&r, "coder-2", "W2", true);
    let _mo = main_only_seam();
    write(&r.child, "src/x.rs", "one\n");
    let first: Value = serde_json::from_str(&r.merge("coder-1").await).unwrap();
    assert_eq!(first["merged"], true, "{first}");
    let pre = common::process::snapshot_tree(&r.orch).unwrap();
    write(&child2, "src/x.rs", "two\n");
    write(&child2, "src/y.rs", "y\n");
    let e = error_of(&r.merge("coder-2").await);
    assert_eq!(common::process::snapshot_tree(&r.orch).unwrap(), pre, "{e}");
    assert_eq!(
        git(&r.orch, &["diff", "--cached", "--name-only"]),
        "notes.txt",
        "the conflict restore must not unstage a path the patch did not touch: {e}"
    );
    let status = git(&r.orch, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.contains("A  notes.txt"), "{status}");
    assert!(!r.orch.join("src/y.rs").exists(), "{e}");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_binary_file_applies_in_main_only_mode() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    let bytes: Vec<u8> = vec![0, 1, 2, 0xff, 0xfe, 0, b'a', b'\n'];
    std::fs::write(r.child.join("blob.bin"), &bytes).unwrap();
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(v["files"], json!(["blob.bin"]), "{out}");
    assert_eq!(std::fs::read(r.orch.join("blob.bin")).unwrap(), bytes);
}

/// Drift D2: `git diff` names a rename by its new path only, so the deleted path was never unstaged
/// (a staged deletion the turn-end restore then reverted) nor restored on a conflict. Every
/// main-only tree diff uses `--no-renames`: a rename lands as a delete plus an add.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merges_a_rename_as_a_delete_plus_an_add() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    std::fs::rename(r.child.join("a.txt"), r.child.join("b.txt")).unwrap();
    let out = r.merge("coder-1").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(v["merged"], true, "{out}");
    assert_eq!(v["files"], json!(["a.txt", "b.txt"]), "{out}");
    assert!(!r.orch.join("a.txt").exists(), "the rename's delete landed");
    assert_eq!(
        std::fs::read_to_string(r.orch.join("b.txt")).unwrap(),
        "a\n"
    );
    // Both paths are unstaged: nothing the merge did looks staged in the integration tree.
    assert_eq!(git(&r.orch, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(&r.orch, &["diff", "--name-status"]), "D\ta.txt");
    assert!(git(&r.orch, &["status", "--porcelain"]).contains("?? b.txt"));
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_later_turn_does_not_restore_the_paths_a_main_only_merge_brought_in() {
    let _g = cleanup_lock();
    let r = main_only_rig("accepted");
    let _mo = main_only_seam();
    write(&r.child, "src/x.rs", "one\n");
    let out = r.merge("coder-1").await;
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["merged"],
        true,
        "{out}"
    );
    // The turn the merge ran in still holds its excused paths: that turn-end consumes them.
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Orchestrator), &r.ctx()),
        None
    );
    // A later turn has no exemption: the uncommitted merged paths are its start state, so the
    // orchestrator is not blamed for them and they are not restored.
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Orchestrator), &r.ctx()),
        None
    );
    assert_eq!(
        std::fs::read_to_string(r.orch.join("src/x.rs")).unwrap(),
        "one\n"
    );
}

// merge_main in a main-only repo (design main-only-repos D7): the integration tree's uncommitted
// changes land as ONE commit on main in the main checkout, so the repo's own pre-commit hook runs
// on the branch it expects. No commit is ever made on another branch. The flag comes from
// `shell_guard::main_only_for_test` through `crate::main_only_seam()`.

/// A `core.hooksPath` pre-commit hook for `root`: it logs the branch it ran on to `marker`, rejects
/// any branch but `main`, then runs `extra` (a second rejection rule). The hook dir sits outside
/// the repo, so the main checkout stays clean.
fn install_hook(root: &Path, marker: &Path, extra: &str) {
    let hooks = root.parent().unwrap().join("githooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let marker = marker.display().to_string().replace('\\', "/");
    let body = format!(
        "#!/bin/sh\nbranch=$(git symbolic-ref --short HEAD)\nprintf '%s\\n' \"$branch\" >> '{marker}'\nif [ \"$branch\" != main ]; then echo 'hook: commits are main-only' >&2; exit 1; fi\n{extra}\n"
    );
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(root, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
}

/// `rig` with the task's integration worktree `orch` as `main_rig` has it, but holding the change
/// UNCOMMITTED (a main-only repo commits nowhere but main) and a main-only pre-commit hook in the
/// repo. Returns the rig and the hook's marker log.
fn main_only_main_rig(title: &str, extra_hook: &str) -> (Rig, PathBuf) {
    let r = rig("merged");
    common::orchestrator_turn::write(
        &r.session,
        &common::orchestrator_turn::Task {
            title: title.into(),
            phase: "implementing".into(),
            work_dir: r.orch.to_string_lossy().into_owned(),
            work_branch: "orch".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let marker = r._tmp.path().join("hook.log");
    install_hook(&r.root, &marker, extra_hook);
    (r, marker)
}

fn snap(dir: &Path) -> String {
    common::process::snapshot_tree(dir).unwrap()
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merge_main_lands_one_commit_on_main_with_the_hook_running() {
    let _g = cleanup_lock();
    let (r, marker) = main_only_main_rig("add a feature", "");
    let _mo = main_only_seam();
    write(&r.orch, "feature.txt", "feature\n");
    let main_before = git(&r.root, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(&r.root, &["rev-list", "--count", "orch"]),
        "1",
        "the integration branch holds no commit before the land"
    );
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(
        (v["merged"].clone(), v["mode"].clone()),
        (json!(true), json!("patch")),
        "{out}"
    );
    // ONE commit on main, titled with the task, and the repo's hook ran on `main` (it rejects any
    // other branch, so a commit anywhere else would have failed).
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "2", "{out}");
    assert_eq!(git(&r.root, &["log", "-1", "--format=%s"]), "add a feature");
    assert_eq!(git(&r.root, &["rev-parse", "HEAD~1"]), main_before);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "main\n");
    assert_eq!(
        std::fs::read_to_string(r.root.join("feature.txt")).unwrap(),
        "feature\n"
    );
    // The main checkout is clean and no commit ever landed on the integration branch (its branch
    // is gone with the worktree).
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    assert!(!r.orch.exists(), "the integration worktree is removed");
    assert_eq!(git(&r.root, &["branch", "--list", "orch"]), "");
    assert_eq!(
        common::orchestrator_turn::read(&r.session)
            .unwrap()
            .work_branch,
        "",
        "the task's work branch is cleared for the handover"
    );
    assert_eq!(
        orch_json(&r, "merge_done.json").unwrap()["outcome"],
        "landed",
        "{out}"
    );
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merge_main_three_way_merges_a_patch_when_main_moved() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("t", "");
    let _mo = main_only_seam();
    // Integration appends a line; main prepended one, so only a 3-way apply fits both.
    write(&r.orch, "a.txt", "a\nb\n");
    r.commit(&r.root, "a.txt", "top\na\n");
    let out = call_main(&r, "auto");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["merged"],
        true,
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(r.root.join("a.txt")).unwrap(),
        "top\na\nb\n"
    );
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
}

/// Drift D2 (see [`main_only_merges_a_rename_as_a_delete_plus_an_add`]): the land stages both
/// paths of a rename, so main's one commit drops `a.txt` and adds `b.txt`.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merge_main_lands_a_rename_as_a_delete_plus_an_add() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("rename a", "");
    let _mo = main_only_seam();
    std::fs::rename(r.orch.join("a.txt"), r.orch.join("b.txt")).unwrap();
    let out = call_main(&r, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(
        (v["merged"].clone(), v["mode"].clone()),
        (json!(true), json!("patch")),
        "{out}"
    );
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "2", "{out}");
    assert_eq!(
        git(
            &r.root,
            &[
                "diff-tree",
                "-r",
                "--no-renames",
                "--name-status",
                "HEAD~1",
                "HEAD",
            ],
        ),
        "D\ta.txt\nA\tb.txt"
    );
    assert!(!r.root.join("a.txt").exists(), "{out}");
    assert_eq!(
        std::fs::read_to_string(r.root.join("b.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    // D7 step 7: the land's path list holds the delete too, so the integration tree clears to its
    // HEAD tree and the worktree and its never-committed branch go.
    assert!(
        !r.orch.exists(),
        "the integration worktree is removed: {out}"
    );
    assert_eq!(git(&r.root, &["branch", "--list", "orch"]), "");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_main_only_conflict_restores_the_main_checkout_exactly() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("t", "");
    let _mo = main_only_seam();
    write(&r.orch, "a.txt", "orch\n");
    r.commit(&r.root, "a.txt", "main\n");
    let (pre, head) = (snap(&r.root), git(&r.root, &["rev-parse", "HEAD"]));
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("merge_main: conflict on a.txt"), "{e}");
    assert!(e.contains("authorized: [coder]"), "{e}");
    // Main is back exactly as it was: same tree, same HEAD, clean status, no conflict markers.
    assert_eq!(snap(&r.root), pre, "{e}");
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(r.root.join("a.txt")).unwrap(),
        "main\n"
    );
    // The change still lives in the integration tree, uncommitted.
    assert_eq!(
        std::fs::read_to_string(r.orch.join("a.txt")).unwrap(),
        "orch\n"
    );
    assert!(r.orch.exists());
    assert!(orch_json(&r, "merge_done.json").is_none());
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn a_main_only_hook_rejection_leaves_main_clean_and_quotes_the_hook() {
    let _g = cleanup_lock();
    // A second rule: main accepts the branch, only the change itself is refused.
    let (r, marker) = main_only_main_rig(
        "t",
        "if git diff --cached --name-only | grep -q reject-me; then echo 'hook: reject-me is not allowed' >&2; exit 1; fi",
    );
    let _mo = main_only_seam();
    write(&r.orch, "reject-me.txt", "x\n");
    let (pre, head) = (snap(&r.root), git(&r.root, &["rev-parse", "HEAD"]));
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.starts_with("[BLOCKED] merge_main:"), "{e}");
    assert!(e.contains("hook: reject-me is not allowed"), "{e}");
    assert!(e.contains("brief a coder"), "{e}");
    assert!(e.contains("call merge_main again"), "{e}");
    // W5/R1 D3: a refusal like every other one, routed to the coder that fixes what the hook names.
    assert!(e.contains("authorized: [coder]"), "{e}");
    assert!(e.ends_with(MERGE_TAG), "{e}");
    // Main stays clean and unchanged; the change is still in the integration tree.
    assert_eq!(snap(&r.root), pre, "{e}");
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    assert!(r.orch.join("reject-me.txt").is_file());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "main\n");
    assert!(orch_json(&r, "merge_done.json").is_none());
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merge_main_pushes_main_in_a_solo_repo_only() {
    let _g = cleanup_lock();
    let _mo = main_only_seam();
    // Solo (origin on the owner's GitHub): main is pushed.
    let (solo, _m) = main_only_main_rig("solo", "");
    let solo_bare = with_origin(&solo);
    write(&solo.orch, "feature.txt", "feature\n");
    let out = call_main(&solo, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("yes")),
        "{out}"
    );
    assert_eq!(
        git(&solo_bare, &["rev-parse", "main"]),
        git(&solo.root, &["rev-parse", "main"]),
        "origin main has the commit"
    );
    // Non-solo (another remote): the commit stays local, nothing is pushed.
    let (shared, _m) = main_only_main_rig("shared", "");
    let shared_bare = add_origin(&shared.root, "https://dev.azure.com/org/proj/_git/shared");
    git(&shared.root, &["push", "-q", "-u", "origin", "main"]);
    write(&shared.orch, "feature.txt", "feature\n");
    let remote_main = git(&shared_bare, &["rev-parse", "main"]);
    let out = call_main(&shared, "auto");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        (v["merged"].clone(), v["pushed"].clone()),
        (json!(true), json!("owner")),
        "{out}"
    );
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("main committed locally, owner pushes"),
        "{out}"
    );
    assert_eq!(git(&shared.root, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(git(&shared_bare, &["rev-parse", "main"]), remote_main);
    assert_eq!(git(&shared_bare, &["branch", "--list", "orch"]), "");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn merge_main_in_a_main_only_repo_with_nothing_to_land_is_refused() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("t", "");
    let _mo = main_only_seam();
    let e = error_of(&call_main(&r, "auto"));
    assert!(e.contains("merge_main: nothing to land"), "{e}");
    assert!(e.ends_with(MERGE_TAG), "{e}");
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "1");
    assert!(
        r.orch.exists(),
        "nothing landed, the integration tree stays"
    );
}

/// W5/R1 D2: the nothing-to-land check runs before the mode switch, so `ask` refuses too and never
/// writes a card request for a land that would commit nothing.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn merge_main_ask_in_a_main_only_repo_with_nothing_to_land_writes_no_card() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("t", "");
    let _mo = main_only_seam();
    let e = error_of(&call_main(&r, "ask"));
    assert!(e.starts_with("[BLOCKED] merge_main:"), "{e}");
    assert!(e.contains("nothing to land"), "{e}");
    assert!(e.ends_with(MERGE_TAG), "{e}");
    assert!(
        orch_json(&r, "merge_request.json").is_none(),
        "no card request for an empty land"
    );
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "1");
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn main_only_merge_main_ask_records_the_diffstat_of_the_patch() {
    let _g = cleanup_lock();
    let (r, _marker) = main_only_main_rig("t", "");
    let _mo = main_only_seam();
    write(&r.orch, "feature.txt", "feature\n");
    let out = call_main(&r, "ask");
    assert!(out.contains("is ready"), "{out}");
    let req = orch_json(&r, "merge_request.json").unwrap();
    assert_eq!(req["main_only"], true, "{req}");
    assert!(
        req["diffstat"].as_str().unwrap().contains("1 file changed"),
        "{req}"
    );
    assert_eq!(git(&r.root, &["rev-list", "--count", "HEAD"]), "1");
}

/// Design thread-settings P6: in place `merge_branch` merges nothing, marks the agent's accepted
/// items merged and says so `[guard: workspace]`; `merge_main` is refused the same way.
#[tokio::test]
async fn in_place_merge_branch_marks_merged_and_merge_main_is_refused() {
    let r = rig("accepted");
    let head = git(&r.orch, &["rev-parse", "HEAD"]);
    let _ip = in_place_seam();
    let out = r.merge("coder-1").await;
    assert!(!out.contains("BLOCKED"), "{out}");
    assert!(out.contains("nothing to merge"), "{out}");
    assert!(out.contains("W1"), "{out}");
    assert_eq!(r.item("W1").status, "merged");
    assert_eq!(git(&r.orch, &["rev-parse", "HEAD"]), head, "nothing merged");
    let out = harness::tools::merge::MergeMain
        .call(json!({}), &r.ctx())
        .await
        .unwrap();
    let e = error_of(&out);
    assert!(e.contains("no integration branch"), "{e}");
    assert!(e.ends_with("[guard: workspace]"), "{e}");
}

/// P3: the bot's `base_tree` in `turn.json` is the drift base: the drift brief diffs it against
/// the work tree and the handover gate names it.
#[tokio::test]
async fn in_place_drift_uses_base_tree() {
    let r = rig("merged");
    let path = common::orchestrator_turn::path(&r.session);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({"title": "t", "phase": "implementing", "design_doc": "docs/designs/x.md", "base_tree": "feedc0de"}).to_string(),
    )
    .unwrap();
    assert_eq!(
        notebook::task_base_tree(&r.session).as_deref(),
        Some("feedc0de")
    );
    let value = json!({"work_item": "DRIFT", "kind": "drift", "goal": "compare"});
    let mut brief = harness::brief::parse(&value, "reviewer").unwrap();
    notebook::drift_brief(&r.session, &mut brief);
    assert!(
        brief
            .context
            .iter()
            .any(|c| c.starts_with("Diff to review: `git diff feedc0de`")),
        "{:?}",
        brief.context
    );
    assert!(
        !brief.context.iter().any(|c| c.contains("..HEAD")),
        "{:?}",
        brief.context
    );
    // No base_sha (no approved design): no drift review, even with base_tree set.
    let mut task = common::orchestrator_turn::read(&r.session).unwrap();
    task.base_sha = String::new();
    common::orchestrator_turn::write(&r.session, &task).unwrap();
    let out = r.notebook(json!({"action": "handover"})).await;
    assert!(!out.contains("drift review"), "{out}");
    assert!(out.contains("not needed"), "{out}");
    // Approved design (base_sha set) and base_tree: refused without a drift pass, names base_tree.
    std::fs::write(
        &path,
        json!({"title": "t", "phase": "implementing", "design_doc": "docs/designs/x.md", "base_sha": "96aba64", "base_tree": "feedc0de"}).to_string(),
    )
    .unwrap();
    let out = r.notebook(json!({"action": "handover"})).await;
    let e = error_of(&out);
    assert!(e.contains("against base feedc0de"), "{e}");
}
