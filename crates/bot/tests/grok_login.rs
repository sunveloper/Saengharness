//! `!grok login` / `!grok logout`: the Grok CLI's device sign-in against a scripted process (argv,
//! the scraped URL + code, the exit-code verdict, the timeout) and the scraper on made-up output.

use bot::agy::acp::{Conn, Launch, Spawn};
use bot::grok::login::{DeviceCode, LOGIN_ARGS, LOGOUT_ARGS, Login, Waits, scrape, url_host};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn launch() -> Launch {
    Launch {
        inputs: Default::default(),
        args: vec!["ignored".into()],
        cwd: PathBuf::from("."),
        env: Vec::new(),
        show_tool_consoles: false,
        job_id: Some("job".into()),
    }
}

fn waits(exit_ms: u64) -> Waits {
    Waits {
        prompt: Duration::from_secs(5),
        exit: Duration::from_millis(exit_ms),
    }
}

/// Made-up device-auth output (the real CLI's wording may differ: the scraper is tolerant).
const SAMPLE: &str = "\x1b[1mSign in to Grok\x1b[0m\nOpen https://accounts.example.com/device?client=cli in your browser\nand enter the code: WXYZ-1234\nWaiting for authorization...\n";

/// A fake CLI: prints `output`, then exits with `code` after `delay` (`None` = never).
fn fake_cli(
    output: &'static str,
    code: Option<i32>,
    delay: Duration,
    seen: Arc<Mutex<Vec<Launch>>>,
) -> Arc<Spawn> {
    Arc::new(move |launch, _procs| {
        seen.lock().unwrap().push(launch.clone());
        let (client_in, mut out) = std::io::pipe()?;
        write!(out, "{output}").unwrap();
        let start = std::time::Instant::now();
        // Keep the pipe open until the process "exits".
        let out = Arc::new(Mutex::new(Some(out)));
        let closer = out.clone();
        Ok(Conn {
            reader: Box::new(std::io::BufReader::new(client_in)),
            writer: Box::new(std::io::sink()),
            pid: None,
            stderr: Arc::new(Mutex::new(String::new())),
            wait: Box::new(move |limit| {
                let end = std::time::Instant::now() + limit;
                loop {
                    if let Some(c) = code
                        && start.elapsed() >= delay
                    {
                        return Some(c);
                    }
                    if std::time::Instant::now() >= end {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }),
            kill: Box::new(move || {
                closer.lock().unwrap().take();
            }),
        })
    })
}

#[test]
fn grok_login_scrapes_url_and_code_from_noisy_output() {
    assert_eq!(
        scrape(SAMPLE),
        Some(DeviceCode {
            url: "https://accounts.example.com/device?client=cli".into(),
            code: Some("WXYZ-1234".into()),
        })
    );
    // Code in the URL query only.
    assert_eq!(
        scrape("Visit https://accounts.example.com/activate?user_code=ABCD-EFGH.\n"),
        Some(DeviceCode {
            url: "https://accounts.example.com/activate?user_code=ABCD-EFGH".into(),
            code: Some("ABCD-EFGH".into()),
        })
    );
    // "Your one-time code is 8K2M9Q" on its own line.
    assert_eq!(
        scrape("Go to https://example.com/device\nYour one-time code is 8K2M9Q\n")
            .and_then(|d| d.code),
        Some("8K2M9Q".into())
    );
    // A word after "code" is not a code.
    assert_eq!(
        scrape("https://example.com/device\nThe code expires in 15 minutes\n").and_then(|d| d.code),
        None
    );
    assert_eq!(scrape("Waiting..."), None);
    assert_eq!(
        url_host("https://accounts.example.com/device?x=1"),
        "accounts.example.com"
    );
}

#[test]
fn grok_login_posts_the_code_and_reports_the_exit() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let login = Login::new(
        launch(),
        fake_cli(SAMPLE, Some(0), Duration::from_millis(200), seen.clone()),
        waits(5_000),
    );
    let (device, verdict) = login.start().expect("prompt");
    assert_eq!(device.code.as_deref(), Some("WXYZ-1234"));
    let text = bot::grok::login::prompt_text(&device);
    assert!(
        text.contains("WXYZ-1234")
            && text.contains("<https://accounts.example.com/device?client=cli>"),
        "{text}"
    );
    assert_eq!(verdict.recv().unwrap(), Ok(()));
    let l = &seen.lock().unwrap()[0];
    assert_eq!(l.args, LOGIN_ARGS.map(String::from));
    assert_eq!(l.job_id, None, "a sign-in is no job");
}

#[test]
fn grok_login_failed_exit_names_the_code_and_hides_links() {
    let login = Login::new(
        launch(),
        fake_cli(
            SAMPLE,
            Some(3),
            Duration::from_millis(200),
            Default::default(),
        ),
        waits(5_000),
    );
    let (_, verdict) = login.start().expect("prompt");
    let text = verdict.recv().unwrap().unwrap_err();
    assert!(text.contains("exit 3"), "{text}");
    assert!(!text.contains("https://"), "{text}");
}

#[test]
fn grok_login_times_out_after_the_login_timeout() {
    let login = Login::new(
        launch(),
        fake_cli(SAMPLE, None, Duration::ZERO, Default::default()),
        waits(200),
    );
    let (_, verdict) = login.start().expect("prompt");
    let text = verdict.recv().unwrap().unwrap_err();
    assert!(text.contains("GROK_LOGIN_TIMEOUT_S"), "{text}");
    // The flow ended: a new one may start.
    assert!(login.start().is_ok());
}

#[test]
fn grok_login_exit_before_a_link_is_the_reply() {
    let login = Login::new(
        launch(),
        fake_cli(
            "error: network unreachable\n",
            Some(1),
            // Not ZERO: `run_flow` scrapes once more after the exit and the reader thread
            // must have pushed the output by then (flaked under a loaded full run).
            Duration::from_millis(100),
            Default::default(),
        ),
        waits(5_000),
    );
    let text = login.start().unwrap_err();
    assert!(
        text.contains("exit 1") && text.contains("network unreachable"),
        "{text}"
    );
}

#[test]
fn grok_login_refuses_a_second_flow_while_one_runs() {
    let login = Login::new(
        launch(),
        fake_cli(SAMPLE, None, Duration::ZERO, Default::default()),
        waits(2_000),
    );
    let (_, _verdict) = login.start().expect("first");
    let text = login.start().unwrap_err();
    assert!(text.starts_with("ℹ️"), "{text}");
}

#[test]
fn grok_logout_runs_the_cli_logout() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let login = Login::new(
        launch(),
        fake_cli("Signed out\n", Some(0), Duration::ZERO, seen.clone()),
        waits(1_000),
    );
    assert_eq!(login.logout(), Ok(()));
    assert_eq!(seen.lock().unwrap()[0].args, LOGOUT_ARGS.map(String::from));
    let login = Login::new(
        launch(),
        fake_cli(
            "not signed in\n",
            Some(2),
            Duration::ZERO,
            Default::default(),
        ),
        waits(1_000),
    );
    let text = login.logout().unwrap_err();
    assert!(
        text.contains("exit 2") && text.contains("not signed in"),
        "{text}"
    );
}

#[test]
fn grok_login_command_is_parsed_ahead_of_the_shorthand() {
    assert_eq!(bot::dispatch::parse("!grok login"), Some("!grok login"));
    assert_eq!(bot::dispatch::parse("!grok logout"), Some("!grok logout"));
    assert_eq!(
        bot::dispatch::parse("!grok"),
        None,
        "bare !grok is the backend switch"
    );
}
