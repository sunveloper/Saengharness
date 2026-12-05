//! `bot::lifecycle::wiring`: the production job consumer (real `Backends`, real commands) built
//! once at boot; a message must reach the CLI spawn. Fakes only: no CLI, no network.

use crate::fake;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::claude::usage::{HttpReply, UsageHttp};
use bot::dispatch::Job;
use bot::lifecycle::{BootSettings, Bot, Spawn, wiring};
use bot::runner::{RunEnd, RunOutput};
use fake::Fake;
use twilight_model::id::Id;

struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 0,
            body: None,
            headers: Vec::new(),
        }
    }
}

#[tokio::test]
async fn a_message_reaches_the_real_backends_spawn() {
    let tmp = tempfile::tempdir().unwrap();
    // `build` sets the process-wide UI language from `UI_LANG`: keep the default other tests
    // assert (th), or their Thai texts flip under a parallel run.
    let pairs = [
        ("DISCORD_CHANNEL_ID", "7"),
        ("SAENGHARNESS_BACKEND", "claude"),
        ("UI_LANG", "th"),
        // The fake `spawn` is the print run; the SDK transport has its own spawn seam.
        ("CLAUDE_TRANSPORT", "print"),
    ];
    let settings = Arc::new(
        common::config::load(&tmp.path().join("config.toml"), move |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| (*v).to_owned())
        })
        .unwrap(),
    );
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let db = tmp.path().join("bot.db");
    let built = wiring::build(wiring::Env {
        settings: settings.clone(),
        db: db.clone(),
        data_dir: tmp.path().to_path_buf(),
        ctx_db: tmp.path().join("ctx.db"),
        exe: tmp.path().join("saengharness.exe"),
        home: tmp.path().join("home"),
        http: Arc::new(NoHttp),
        spawn: Arc::new(move |spec, _procs, _hooks| {
            let mut text = spec.args.join(" ");
            text.push_str(spec.stdin.as_deref().unwrap_or(""));
            log.lock().unwrap().push(text);
            Ok(RunOutput {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
                end: RunEnd::Exited,
            })
        }),
    })
    .unwrap();
    assert!(built.commands.is_some(), "the real commands are wired");
    let refuse: Spawn = Box::new(|_| Err(std::io::Error::other("tests spawn no successor")));
    let fake = Fake::new();
    let (bot, _queued) = Bot::assemble_with(
        BootSettings::from_settings(&settings),
        &db,
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(built),
    )
    .unwrap();
    let jobs = bot.jobs.clone().expect("job consumer wired");
    jobs.start(
        Job {
            channel: Id::new(42),
            prompt: "hello wiring".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    for _ in 0..500 {
        if seen
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("hello wiring"))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "the prompt never reached the spawn: {:?}",
        seen.lock().unwrap()
    );
}

/// Every boot hook `build` wires, driven through the real `Commands` it returns: the account
/// hooks (session id, clear, profile summary, model plan, expired-spare probe, login),
/// `Env::production`, and the boot loops (guard, warmup, usage board,
/// kanban) polled for a moment. `CLAUDE_COMMAND` names a missing file: no CLI ever spawns.
#[tokio::test]
async fn the_boot_hooks_and_loops_run_through_the_built_commands() {
    use bot::jobs::{Jobs, Parts, Shared};
    fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let creds = |dir: &std::path::Path, oauth: serde_json::Value| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(".credentials.json"),
            serde_json::json!({ "claudeAiOauth": oauth }).to_string(),
        )
        .unwrap();
    };
    let (d1, d2, d3) = (
        home.join(".claude"),
        home.join(".claude-2"),
        home.join(".claude-3"),
    );
    creds(&d1, serde_json::json!({"accessToken": "t1"}));
    // Expired: the guard probes it once before handing it out.
    creds(
        &d2,
        serde_json::json!({"accessToken": "t2", "expiresAt": 1000}),
    );
    creds(&d3, serde_json::json!({"accessToken": "t3"}));
    // A bad `[pricing_*]` section: the boot keeps the embedded table and warns.
    let config = tmp.path().join("config.toml");
    std::fs::write(
        &config,
        "[pricing_bad]
input = 1
",
    )
    .unwrap();
    let no_claude = tmp
        .path()
        .join("no-claude.exe")
        .to_string_lossy()
        .into_owned();
    let pairs: std::collections::HashMap<String, String> = [
        ("DISCORD_CHANNEL_ID", "7"),
        ("DISCORD_OWNER_ID", "42"),
        ("SAENGHARNESS_BACKEND", "claude"),
        ("UI_LANG", "th"),
        ("SAENGHARNESS_USAGE_DASHBOARD_CHANNEL_ID", "9"),
        ("CLAUDE_MAIN_GUARD", "true"),
        ("CLAUDE_COMMAND", no_claude.as_str()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let settings =
        Arc::new(common::config::load(&config, move |k: &str| pairs.get(k).cloned()).unwrap());
    let production = wiring::Env::production(
        settings.clone(),
        &common::paths::Paths::new(&config, None),
        tokio::runtime::Handle::current(),
    );
    assert_eq!(production.db, tmp.path().join("saengharness.db"));
    let db = tmp.path().join("bot.db");
    let built = wiring::build(wiring::Env {
        settings,
        db: db.clone(),
        data_dir: tmp.path().to_path_buf(),
        ctx_db: tmp.path().join("ctx.db"),
        exe: tmp.path().join("saengharness.exe"),
        home,
        http: Arc::new(NoHttp),
        spawn: Arc::new(|_, _, _| {
            Err(bot::runner::RunError::Input(std::io::Error::other(
                "tests spawn no CLI",
            )))
        }),
    })
    .unwrap();
    let open = || common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    let fake = Fake::new();
    let queue = fake::new_queue(&fake);
    let shared = Shared {
        procs: Arc::new(bot::kill_job::JobProcs::default()),
        phases: Arc::new(bot::job_phase::JobPhases::new()),
        sessions: Arc::new(bot::session::SessionStore::new(
            tmp.path(),
            "claude",
            open(),
        )),
        live: bot::live_progress::LiveProgress::new(
            open(),
            bot::live_progress::Settings::default(),
            queue.clone(),
        ),
        snapshots: Arc::new(bot::watch::Snapshots::default()),
        pending: Arc::new(bot::session::pending::Pending::new(open())),
    };
    let backend = (built.backend)(&shared);
    let jobs = Jobs::new(Parts {
        shared,
        backend,
        queue,
        outbox: Arc::new(bot::out::outbox::Outbox::new(open())),
        cards: Arc::new(bot::cards::Cards::new(open())),
        download: Arc::new(bot::attachments::Http(reqwest::Client::new())),
        limits: bot::watch::Limits::default(),
    });
    let commands = (built.commands.expect("commands wired"))(jobs.parts(), jobs.clone());
    let mut loops: Vec<_> = built.loops.into_iter().map(tokio::spawn).collect();

    let acc = commands.accounts.clone();
    let (d1, d2, d3) = (
        d1.to_string_lossy().into_owned(),
        d2.to_string_lossy().into_owned(),
        d3.to_string_lossy().into_owned(),
    );
    // Pin a thread (clear-session hook), give it a session id, then list the spares the limit
    // card offers: the expired spare is probed (the CLI is missing: refused), the next one takes
    // the session id.
    acc.set_thread_dir(42, &d1).unwrap();
    let sid = tmp.path().join("sessions").join("42");
    std::fs::create_dir_all(&sid).unwrap();
    std::fs::write(
        sid.join(bot::backends::SESSION_ID_FILE),
        "sid-1
",
    )
    .unwrap();
    let moved = tokio::task::spawn_blocking(move || {
        let spare = acc.spares(42).into_iter().next()?;
        acc.move_to(42, &spare).map(|f| f.to)
    })
    .await
    .unwrap();
    assert_eq!(
        moved.as_deref(),
        Some(d3.as_str()),
        "the expired spare is skipped"
    );
    let acc = &commands.accounts;
    assert!(
        !acc.rows().0.is_empty(),
        "rows read the profile summary hook"
    );
    assert!(
        acc.start_login(&d2).is_err(),
        "no claude CLI: the login cannot spawn"
    );

    tokio::time::sleep(Duration::from_millis(1500)).await;
    for task in loops.drain(..) {
        task.abort();
    }
}
