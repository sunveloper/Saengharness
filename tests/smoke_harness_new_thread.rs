//! Live smoke S5.44 (docs/smoke-checks.md): a new harness thread's first turn with the rules
//! folded in (`clear::folded_rules_text`, no separate prime call). This build's
//! `saengharness harness run` on DeepSeek gets a rules section plus the owner's message; it must
//! follow the rule and answer the message in one turn, touching no repo file. Needs
//! `DEEPSEEK_API_KEY` (env or `.dev/config.toml`).
//! Run: `cargo test --test all smoke_harness_new_thread:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::clear::{folded_rules_text, reply_language_directive};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;

const CID: u64 = 5144;
const JOB: &str = "smoke-s5-44";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_new_harness_thread_follows_folded_rules_and_answers_in_one_turn() {
    let key = crate::dev_keys::deepseek_key();
    assert!(!key.trim().is_empty(), "DeepSeek key missing");

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("git on PATH")
        .success();
    assert!(ok, "git init failed");
    std::fs::write(repo.join("notes.txt"), "first line\n").unwrap();

    let map: HashMap<String, String> =
        [(crate::dev_keys::DEEPSEEK.to_string(), key.clone())].into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    crate::dev_keys::write_flat(settings.config_file(), &key);
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    crate::dev_keys::pin_live(settings.config_file());
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let e = models_fake::blank();
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions,
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    });

    let sections = ["### Project rules\n\nEnd every reply with the word PINEAPPLE.".to_owned()];
    let prompt = format!(
        "{}Reply with exactly the words `smoke folded ok`.\n\n{}",
        folded_rules_text(&sections).unwrap(),
        reply_language_directive("English")
    );
    let started = std::time::Instant::now();
    let reply = backends.run(ANVIL, &prompt, CID, JOB);
    let notes = std::fs::read_to_string(repo.join("notes.txt")).unwrap();
    println!("reply: {reply}\nms: {}", started.elapsed().as_millis());
    assert!(reply.to_lowercase().contains("smoke folded ok"), "{reply}");
    assert!(reply.contains("PINEAPPLE"), "rule not followed: {reply}");
    assert_eq!(notes, "first line\n", "the turn touched the repo");
}
