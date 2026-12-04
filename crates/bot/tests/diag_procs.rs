//! `diag procs` (docs/dev-scripts.md#saengharness-diag-procs): census parsing, main detection,
//! markers, classification, prompt shortening (`Format-CommandLineForDisplay` cases), rendering, and one real census.

use std::path::Path;

use bot::diag_procs::{
    Proc, Report, census, classify, is_main, markers, parse_census, render, shorten, words,
};
use common::process::ProgramInputs;

fn p(pid: u32, ppid: u32, name: &str, cmd: &str) -> Proc {
    Proc {
        pid,
        ppid,
        name: name.into(),
        cmd: cmd.into(),
    }
}

const BOT: &str = r#""C:\Users\u\AppData\Local\Saengharness\saengharness.exe""#;
const SESS: &str = r"C:\Users\u\AppData\Local\Saengharness\sessions";

#[test]
fn parses_an_array_one_object_and_rejects_junk() {
    let many = r#"[{"ProcessId":4,"ParentProcessId":0,"Name":"System","CommandLine":null},
                   {"ProcessId":9,"ParentProcessId":4,"Name":"a.exe","CommandLine":"a.exe -x"},
                   {"Name":"no-pid"}]"#;
    assert_eq!(
        parse_census(many).unwrap(),
        vec![p(4, 0, "System", ""), p(9, 4, "a.exe", "a.exe -x")]
    );
    let one = r#"{"ProcessId":7,"ParentProcessId":1,"Name":"x","CommandLine":"x"}"#;
    assert_eq!(parse_census(one).unwrap(), vec![p(7, 1, "x", "x")]);
    assert!(
        parse_census("nope")
            .unwrap_err()
            .starts_with("census is not JSON")
    );
    assert!(
        parse_census("3")
            .unwrap_err()
            .starts_with("census is not a list")
    );
}

#[test]
fn words_split_outside_quotes() {
    assert_eq!(
        words(r#""C:\a b\x.exe" --config "C:\c d.toml"  run"#),
        ["C:\\a b\\x.exe", "--config", "C:\\c d.toml", "run"]
    );
    assert_eq!(words(r#"a "" b"#), ["a", "", "b"]);
    assert!(words("   ").is_empty());
}

#[test]
fn the_main_process_has_no_subcommand() {
    assert!(is_main(&p(1, 0, "saengharness.exe", BOT)));
    assert!(is_main(&p(
        1,
        0,
        "Saengharness.EXE",
        &format!("{BOT} --config C:\\c.toml")
    )));
    assert!(is_main(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} --config=C:\\c.toml")
    )));
    assert!(!is_main(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} harness run --headless")
    )));
    assert!(!is_main(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} --config c tray-host")
    )));
    assert!(!is_main(&p(1, 0, "other.exe", BOT)));
}

#[test]
fn diag_runs_are_tools_not_bot_work() {
    use bot::diag_procs::is_diag;
    assert!(is_diag(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} diag procs")
    )));
    assert!(is_diag(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} --config c diag log")
    )));
    assert!(!is_diag(&p(
        1,
        0,
        "saengharness.exe",
        &format!("{BOT} harness run diag")
    )));
    assert!(!is_diag(&p(1, 0, "saengharness.exe", BOT)));
    assert!(!is_diag(&p(1, 0, "cmd.exe", "cmd diag")));
}

#[test]
fn markers_keep_paths_and_skip_bare_commands() {
    let inputs = ProgramInputs {
        claude_command: Some("claude".into()),
        agy_command: Some(r"C:\tools\agy.exe".into()),
        ..ProgramInputs::default()
    };
    assert_eq!(
        markers(Path::new(SESS), &inputs),
        [SESS.to_string(), r"C:\tools\agy.exe".to_string()]
    );
    let same = ProgramInputs {
        claude_command: Some(r"C:\Tools\AGY.exe".into()),
        agy_command: Some(r"C:\tools\agy.exe".into()),
        ..ProgramInputs::default()
    };
    assert_eq!(
        markers(Path::new(SESS), &same).len(),
        2,
        "case-insensitive dedupe"
    );
}

#[test]
fn classify_splits_live_children_from_leftovers() {
    let m = vec![SESS.to_string()];
    let procs = vec![
        p(10, 1, "saengharness.exe", BOT),
        p(
            11,
            10,
            "saengharness.exe",
            &format!("{BOT} harness run --session-dir {SESS}\\1"),
        ),
        p(12, 11, "bash.exe", "bash -c ls"), // under the bot, no marker: still its work
        p(20, 999, "node.exe", &format!("node agy --cwd {SESS}\\2")), // orphan with marker
        p(21, 999, "saengharness.exe", &format!("{BOT} mcp memory")), // orphan bot child
        p(30, 1, "node.exe", "node unrelated.js"),
        p(40, 1, "saengharness.exe", &format!("{BOT} diag procs")), // me
        p(41, 40, "powershell.exe", &format!("powershell {SESS}")), // my census
        p(
            42,
            1,
            "saengharness.exe",
            &format!("{BOT} diag procs --full"),
        ), // another diag run
        p(
            43,
            1,
            "saengharness.exe",
            &format!("{BOT} --config c tray-host"),
        ), // orphan tray host
    ];
    let r = classify(&procs, &m, 40);
    assert_eq!(r.mains.iter().map(|p| p.pid).collect::<Vec<_>>(), [10]);
    assert_eq!(
        r.children.iter().map(|p| p.pid).collect::<Vec<_>>(),
        [11, 12]
    );
    assert_eq!(
        r.leftovers.iter().map(|p| p.pid).collect::<Vec<_>>(),
        [20, 21, 43]
    );
}

#[test]
fn classify_without_a_bot_makes_every_bot_child_a_leftover() {
    let procs = vec![
        p(5, 1, "saengharness.exe", &format!("{BOT} harness run")),
        p(6, 5, "claude.exe", "claude -p hi"),
        p(7, 7, "x.exe", "self-parented"),
    ];
    let r = classify(&procs, &[r"C:\nope".into()], 4242);
    assert!(r.mains.is_empty());
    assert!(r.children.is_empty());
    assert_eq!(r.leftovers.iter().map(|p| p.pid).collect::<Vec<_>>(), [5]);
}

#[test]
fn shorten_cuts_only_the_prompt_payload() {
    let long = "abcdefghijklmnopqrstuvwxyz";
    assert_eq!(
        shorten(&format!("claude -p \"{long} more\" --model haiku")),
        "claude -p \"abcdefghijklmnopqrst...\" --model haiku"
    );
    assert_eq!(
        shorten(&format!("grok --single '{long}'")),
        "grok --single 'abcdefghijklmnopqrst...'"
    );
    assert_eq!(
        shorten(&format!("x --prompt {long} words --json")),
        "x --prompt abcdefghijklmnopqrst... --json"
    );
    // flag followed by a flag, a short payload, and a flag-looking substring stay whole
    assert_eq!(
        shorten("cursor -p --output-format json"),
        "cursor -p --output-format json"
    );
    assert_eq!(shorten("claude -p short --x"), "claude -p short --x");
    assert_eq!(shorten("a--prompt-b c-p"), "a--prompt-b c-p");
    assert_eq!(shorten("tail -p"), "tail -p");
    assert_eq!(
        shorten("q -p \"unclosed payload that is long"),
        "q -p \"unclosed payload tha...\""
    );
}

#[test]
fn render_lists_each_section_and_the_verdict() {
    let clear = render(&Report::default(), false);
    assert_eq!(
        clear,
        "== Saengharness main process ==\n  (not running)\n\n== Running under the bot ==\n  (none)\n\n== Leftover bot processes (no running bot above them) ==\n  (none)\n\nAll clear.\n"
    );
    let r = Report {
        mains: vec![p(10, 1, "saengharness.exe", BOT)],
        children: vec![p(11, 10, "bash.exe", "bash -c ok")],
        leftovers: vec![p(
            20,
            9,
            "claude.exe",
            "claude -p abcdefghijklmnopqrstuvwxyz",
        )],
    };
    let out = render(&r, false);
    assert!(
        out.contains("  RUNNING  PID=10      saengharness.exe\n"),
        "{out}"
    );
    assert!(
        out.contains("  CHILD    PID=11      PPID=10      bash.exe\n           bash -c ok\n"),
        "{out}"
    );
    assert!(out.contains("claude -p abcdefghijklmnopqrst...\n"), "{out}");
    assert!(
        out.ends_with("Found 1 leftover Saengharness process(es).\n"),
        "{out}"
    );
    assert!(render(&r, true).contains("claude -p abcdefghijklmnopqrstuvwxyz\n"));
}

#[cfg(windows)]
#[test]
fn a_real_census_sees_this_test_process() {
    let procs = census(&std::env::temp_dir()).unwrap();
    let me = std::process::id();
    let mine = procs
        .iter()
        .find(|p| p.pid == me)
        .expect("own pid in census");
    assert!(!mine.cmd.is_empty(), "{mine:?}");
    assert!(procs.len() > 10);
}
