//! `harness::child_ask_plan` / `resolve_child_profile`: the argv, env and cwd of one feedback ask
//! of a sub-agent (docs/llm-feedback.md#sub-agents). Real temp dirs, no process spawned.

use std::fs;
use std::path::Path;

use bot::harness::{self, CHILD_DEPTH_ENV, CHILD_PARENT_TREE_ENV, child_ask_plan};
use bot::llm_feedback::Child;

fn child(dir: &Path) -> Child {
    Child {
        name: "scout-1".into(),
        dir: dir.join("agents").join("scout-1"),
        role: "scout".into(),
        profile: String::new(),
        effort: None,
        model: "child-model".into(),
        cwd: None,
        parent_tree: None,
        mtime: 0,
    }
}

fn get<'a>(env: &'a [(String, String)], key: &str) -> Vec<&'a str> {
    env.iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .collect()
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(String::as_str)
}

fn plan(c: &Child, tmp: &Path, pending: Option<&str>) -> harness::ChildAsk {
    child_ask_plan(
        vec![("SAENGHARNESS_LLM_BASE_URL".into(), "http://h".into())],
        "profile-model",
        c,
        &tmp.join("data"),
        tmp,
        pending,
        "debug",
    )
}

#[test]
fn argv_is_read_only_on_the_childs_own_session() {
    let tmp = tempfile::tempdir().unwrap();
    let c = child(tmp.path());
    let p = plan(&c, tmp.path(), None);
    assert!(p.args.iter().any(|a| a == "--read-only"));
    assert_eq!(p.args.last().map(String::as_str), Some("--read-only"));
    assert_eq!(flag(&p.args, "--session-id"), Some("main"));
    assert_eq!(
        flag(&p.args, "--session-dir"),
        Some(c.dir.to_string_lossy().as_ref())
    );
    assert_eq!(flag(&p.args, "--agent"), Some("scout"));
    assert_eq!(flag(&p.args, "--model"), Some("child-model"));
    assert_eq!(p.model, "child-model");
}

#[test]
fn a_blank_child_model_falls_back_to_the_profile_model() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = child(tmp.path());
    c.model = String::new();
    let p = plan(&c, tmp.path(), None);
    assert_eq!(flag(&p.args, "--model"), Some("profile-model"));
    assert_eq!(p.model, "profile-model");
}

#[test]
fn env_holds_depth_1_the_profile_env_and_the_parent_tree_only_when_set() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = child(tmp.path());
    let p = plan(&c, tmp.path(), None);
    assert_eq!(get(&p.env, CHILD_DEPTH_ENV), ["1"]);
    assert_eq!(get(&p.env, "SAENGHARNESS_LLM_BASE_URL"), ["http://h"]);
    assert_eq!(get(&p.env, "HARNESS_LOG_LEVEL"), ["debug"]);
    assert!(get(&p.env, harness::SKILL_DIRS_ENV)[0].contains("skills"));
    assert!(get(&p.env, harness::ROLES_DIR_ENV)[0].ends_with("roles"));
    assert!(get(&p.env, CHILD_PARENT_TREE_ENV).is_empty());
    c.parent_tree = Some("/repo/parent".into());
    let p = plan(&c, tmp.path(), None);
    assert_eq!(get(&p.env, CHILD_PARENT_TREE_ENV), ["/repo/parent"]);
}

#[test]
fn the_rules_file_env_needs_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let c = child(tmp.path());
    assert!(
        get(
            &plan(&c, tmp.path(), None).env,
            harness::BACKEND_RULES_FILE_ENV
        )
        .is_empty()
    );
    let file = tmp.path().join(bot::session::rules::SUB_AGENT_FILE);
    fs::write(&file, "rules").unwrap();
    let p = plan(&c, tmp.path(), None);
    assert_eq!(
        get(&p.env, harness::BACKEND_RULES_FILE_ENV),
        [file.to_string_lossy().as_ref()]
    );
}

#[test]
fn cwd_is_the_childs_dir_else_the_pending_repo_else_none() {
    let tmp = tempfile::tempdir().unwrap();
    let (own, repo) = (tmp.path().join("own"), tmp.path().join("repo"));
    fs::create_dir_all(&own).unwrap();
    fs::create_dir_all(&repo).unwrap();
    let repo_s = repo.to_string_lossy().into_owned();
    let mut c = child(tmp.path());
    c.cwd = Some(own.to_string_lossy().into_owned());
    let p = plan(&c, tmp.path(), Some(&repo_s));
    assert_eq!(p.cwd.as_deref(), Some(own.as_path()));
    assert_eq!(flag(&p.args, "--cwd"), Some(own.to_string_lossy().as_ref()));
    // Meta.cwd gone (a merged worktree): the thread's pending repo.
    c.cwd = Some(tmp.path().join("gone").to_string_lossy().into_owned());
    let p = plan(&c, tmp.path(), Some(&repo_s));
    assert_eq!(p.cwd.as_deref(), Some(repo.as_path()));
    // Both gone: no --cwd.
    let p = plan(&c, tmp.path(), Some("/no/such/dir"));
    assert_eq!(p.cwd, None);
    assert_eq!(flag(&p.args, "--cwd"), None);
}

fn config(tmp: &Path) -> std::path::PathBuf {
    let file = tmp.join("config.toml");
    fs::write(
        &file,
        "[anvil]\ndefault_profile = \"thread\"\n\n[provider_p]\nbase_url = \"http://h\"\n\n\
         [profile_thread]\nprovider = \"p\"\nmodel = \"m-thread\"\n\n\
         [profile_kid]\nprovider = \"p\"\nmodel = \"m-kid\"\neffort = \"medium\"\n",
    )
    .unwrap();
    file
}

#[test]
fn a_blank_profile_is_the_thread_default_and_a_named_one_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let file = config(tmp.path());
    let r = harness::resolve_child_profile(&file, tmp.path(), "thread", "", None).unwrap();
    assert_eq!(r.profile.name, "thread");
    let r = harness::resolve_child_profile(&file, tmp.path(), "thread", "kid", None).unwrap();
    assert_eq!(r.profile.model, "m-kid");
    assert_eq!(
        r.profile.effort.as_deref(),
        Some("medium"),
        "absent: the profile's own"
    );
    // Contract f: the child's `agent.json` `effort` is what it runs.
    let r =
        harness::resolve_child_profile(&file, tmp.path(), "thread", "kid", Some("low")).unwrap();
    assert_eq!(r.profile.effort.as_deref(), Some("low"));
}

#[test]
fn an_unknown_profile_is_an_err_with_the_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let file = config(tmp.path());
    let err =
        harness::resolve_child_profile(&file, tmp.path(), "thread", "gone", None).unwrap_err();
    assert_eq!(err, "profile \"gone\" is no longer offered");
    // An unreadable catalog is an Err too (the read error text).
    let missing = tmp.path().join("none.toml");
    assert!(harness::resolve_child_profile(&missing, tmp.path(), "", "kid", None).is_err());
}
