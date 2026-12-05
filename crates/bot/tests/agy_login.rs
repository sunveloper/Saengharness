//! `!agy login`: the CLI's own code sign-in (`agy acp --login`, link only) against a scripted
//! process: argv/env, the posted link, the pasted code on stdin, the exit-code verdict.

use bot::agy::acp::{Conn, Launch, Spawn};
use bot::agy::login::{LINK_ONLY_ENV, Login, Waits, clean_code, find_link};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn launch() -> Launch {
    Launch {
        inputs: Default::default(),
        args: vec!["ignored".into()],
        cwd: PathBuf::from("."),
        env: vec![("SSH_CONNECTION".into(), "stale".into())],
        show_tool_consoles: false,
        job_id: Some("job".into()),
    }
}

fn waits() -> Waits {
    Waits {
        link: Duration::from_secs(5),
        code: Duration::from_secs(5),
        exit: Duration::from_secs(5),
    }
}

/// A fake CLI: prints the link, reads one line, exits 0 when it is `good-code`.
fn fake_cli(seen: Arc<Mutex<Vec<(Launch, String)>>>) -> Arc<Spawn> {
    Arc::new(move |launch, _procs| {
        let (client_in, mut out) = std::io::pipe()?;
        let (agent_in, client_out) = std::io::pipe()?;
        writeln!(
            out,
            "Open https://accounts.example.com/o/oauth2?x=1 to sign in"
        )
        .unwrap();
        let code = Arc::new(Mutex::new(None::<i32>));
        let (log, code_w, l) = (seen.clone(), code.clone(), launch.clone());
        std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(agent_in).read_line(&mut line).unwrap();
            let line = line.trim().to_owned();
            *code_w.lock().unwrap() = Some(if line == "good-code" { 0 } else { 1 });
            log.lock().unwrap().push((l, line));
            drop(out);
        });
        Ok(Conn {
            reader: Box::new(BufReader::new(client_in)),
            writer: Box::new(client_out),
            pid: None,
            stderr: Arc::new(Mutex::new(String::new())),
            wait: Box::new(move |limit| {
                let end = std::time::Instant::now() + limit;
                while std::time::Instant::now() < end {
                    if let Some(c) = *code.lock().unwrap() {
                        return Some(c);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                None
            }),
            kill: Box::new(|| {}),
        })
    })
}

#[test]
fn agy_login_posts_the_link_and_hands_the_code_to_the_cli() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let login = Login::new(launch(), fake_cli(seen.clone()), waits());
    let link = login.start().unwrap();
    assert_eq!(link, "https://accounts.example.com/o/oauth2?x=1");
    assert_eq!(
        login.start().unwrap(),
        link,
        "a running sign-in reposts its link"
    );
    login.submit("  good-code \n").unwrap();
    let seen = seen.lock().unwrap();
    let (l, code) = &seen[0];
    assert_eq!(code, "good-code");
    assert_eq!(l.args, ["acp", "--login"]);
    assert_eq!(l.job_id, None);
    let ssh: Vec<_> = l.env.iter().filter(|(k, _)| k == LINK_ONLY_ENV.0).collect();
    assert_eq!(
        ssh,
        [&(LINK_ONLY_ENV.0.to_owned(), LINK_ONLY_ENV.1.to_owned())]
    );
}

#[test]
fn agy_login_rejected_code_fails_and_a_code_without_a_flow_is_refused() {
    let login = Login::new(launch(), fake_cli(Arc::default()), waits());
    assert!(login.submit("x").unwrap_err().contains("!agy login"));
    login.start().unwrap();
    let err = login.submit("bad").unwrap_err();
    assert!(err.contains("exit 1"), "{err}");
    assert!(login.submit("good-code").is_err(), "the flow is used up");
}

#[test]
fn agy_login_code_and_link_parsing() {
    assert_eq!(clean_code(" abc "), Ok("abc"));
    assert!(clean_code("").is_err());
    assert!(clean_code("a\u{7}b").is_err());
    assert!(clean_code(&"x".repeat(3000)).is_err());
    assert_eq!(
        find_link("go to <https://a.example.com/x> now").as_deref(),
        Some("https://a.example.com/x")
    );
    assert_eq!(find_link("no link"), None);
}

#[test]
fn agy_login_spawn_failure_is_the_reply() {
    let spawn: Arc<Spawn> = Arc::new(|_l, _p| Err(std::io::Error::other("no agy")));
    let login = Login::new(launch(), spawn, waits());
    assert!(login.start().unwrap_err().contains("no agy"));
}

#[tokio::test]
async fn agy_login_command_posts_the_link_then_the_verdict() {
    use bot::dispatch::commands::agy_login_command;
    assert!(agy_login_command(None, "").await.content.starts_with("❌"));
    let login = Arc::new(Login::new(launch(), fake_cli(Arc::default()), waits()));
    let link = agy_login_command(Some(login.clone()), "").await;
    assert!(
        link.content
            .contains("<https://accounts.example.com/o/oauth2?x=1>"),
        "{}",
        link.content
    );
    let buttons = serde_json::to_string(&link.components).unwrap();
    assert!(
        buttons.contains(&bot::agy::login::custom_id("paste")),
        "{buttons}"
    );
    let done = agy_login_command(Some(login), " good-code ").await;
    assert!(done.content.starts_with("✅"), "{}", done.content);
    assert!(done.components.is_empty());
}

/// The router plus the temp dir its cards store lives in (drop the router first).
fn router(
    fake: &Arc<crate::fake::Fake>,
    login: Arc<Login>,
) -> (bot::router::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("cards.db"), &[bot::MIGRATIONS]).unwrap();
    let (sender, _turns) = tokio::sync::mpsc::unbounded_channel();
    let router = bot::router::Router::new(
        crate::fake::new_queue(fake),
        Arc::new(bot::cards::Cards::new(conn)),
        None,
        None,
        sender,
    )
    .with_agy_login(login);
    (router, dir)
}

fn click(custom_id: &str, values: &[&str]) -> bot::router::Click {
    bot::router::Click {
        custom_id: custom_id.to_owned(),
        user: None,
        channel: Some(crate::fake::channel()),
        parent: None,
        interaction: crate::fake::interaction(Some(crate::fake::msg(500))),
        components: Vec::new(),
        v2: false,
        values: values.iter().map(|v| (*v).to_owned()).collect(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agy_login_button_opens_the_modal_and_its_submit_signs_in() {
    use bot::agy::login::{checking_text, code_modal, custom_id, expired_text, signed_in_text};
    let fake = crate::fake::Fake::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let login = Arc::new(Login::new(launch(), fake_cli(seen.clone()), waits()));
    let (router, _dir) = router(&fake, login.clone());
    router.click(click(&custom_id("paste"), &[])).await;
    assert!(
        fake.lock().modals.is_empty(),
        "no sign-in running: no modal"
    );
    assert_eq!(fake.lock().sent_contents(), [expired_text()]);

    login.start().unwrap();
    router.click(click(&custom_id("paste"), &[])).await;
    let modal = fake.lock().modals.last().cloned().expect("a modal");
    assert_eq!(modal, code_modal());
    assert_eq!(modal.custom_id, custom_id("code"));
    assert_eq!(modal.inputs.len(), 1);
    router
        .click(click(&modal.custom_id, &["  good-code \n"]))
        .await;
    assert_eq!(seen.lock().unwrap()[0].1, "good-code", "cleaned code");
    assert_eq!(
        fake.lock().sent_contents()[1..],
        [checking_text().to_owned(), signed_in_text().to_owned()]
    );

    router.click(click(&modal.custom_id, &["good-code"])).await;
    assert_eq!(
        fake.lock().sent_contents().last(),
        Some(&expired_text()),
        "a finished flow is gone"
    );
}

#[test]
fn agy_login_command_is_parsed_ahead_of_the_shorthand() {
    assert_eq!(bot::dispatch::parse("!agy login"), Some("!agy login"));
    assert_eq!(bot::dispatch::parse("!agy login abc"), Some("!agy login"));
    assert_ne!(bot::dispatch::parse("!agy"), Some("!agy login"));
}
