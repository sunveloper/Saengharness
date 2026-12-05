//! Tool-output compaction (docs/efficiency.md): per-fixture invariants, stage behavior, guards.

use common::efficiency::collapse::{collapse, expand};
use common::efficiency::elide::is_needle;
use common::efficiency::filters::{is_vcs, parse, select};
use common::efficiency::normalize::normalize;
use common::efficiency::{
    Config, Input, Output, Stage, ToolClass, compact, needles_survive, never_worse, pays,
};
use sha2::{Digest, Sha256};

const STASH: &str = "stash";

fn tok(s: &str) -> usize {
    s.chars().count().div_ceil(4)
}

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/efficiency/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("fixture {path}: {e}"))
        .replace("\r\n", "\n")
        .replace("<ESC>", "\x1b")
        .replace("<CR>", "\r")
}

fn run(tool: &str, text: &str, cfg: &Config, stash: Option<&str>) -> Output {
    let input = Input {
        tool,
        class: ToolClass::of(tool),
        command: None,
        text,
        stash_dir: stash,
    };
    compact(&input, cfg, &tok)
}

/// Low thresholds so the elide stage fires on the small hand-written fixtures.
fn small() -> Config {
    Config {
        elide_tokens: 150,
        head_lines: 10,
        tail_lines: 8,
        needle_lines: 5,
        ..Config::default()
    }
}

const FIXTURES: [(&str, &str); 8] = [
    ("cargo_build_error.txt", "run_terminal_command"),
    ("cargo_test_fail.txt", "run_terminal_command"),
    ("npm_install.txt", "run_terminal_command"),
    ("cr_progress.txt", "task_output"),
    ("code_search_hits.txt", "code_search"),
    ("glob_files.txt", "glob"),
    ("json_blob.json", "craft_call"),
    ("repeat_log.txt", "run_terminal_command"),
];

/// Marker's `K more error lines in the stash`, 0 when absent.
fn marker_k(out: &str) -> usize {
    out.lines()
        .filter(|l| l.starts_with("[elided ") && l.contains("; full output: "))
        .filter_map(|l| l.strip_suffix(" more error lines in the stash]"))
        .filter_map(|l| l.rsplit("; ").next()?.parse().ok())
        .next()
        .unwrap_or(0)
}

/// Needle lines of the cosmetically cleaned input (ANSI and trailing whitespace are not content).
fn assert_needles(file: &str, class: ToolClass, input: &str, out: &str) {
    let have: std::collections::HashSet<&str> = out.lines().collect();
    let clean = normalize(class, input);
    let missing = clean
        .lines()
        .filter(|l| is_needle(l) && !have.contains(l))
        .count();
    assert!(
        missing == 0 || missing <= marker_k(out),
        "{file}: {missing} needle lines lost, marker K={}",
        marker_k(out)
    );
}

#[test]
fn fixtures_hold_every_invariant() {
    for cfg in [Config::default(), small()] {
        for (file, tool) in FIXTURES {
            let raw = fixture(file);
            let a = run(tool, &raw, &cfg, Some(STASH));
            let b = run(tool, &raw, &cfg, Some(STASH));
            assert_eq!(a, b, "{file}: two runs differ");
            assert!(tok(&a.text) <= tok(&raw), "{file}: output larger");
            assert_needles(file, ToolClass::of(tool), &raw, &a.text);
            let again = run(tool, &a.text, &cfg, Some(STASH));
            assert_eq!(again.text, a.text, "{file}: not idempotent");
            for s in &a.stages {
                assert!(s.after <= s.before, "{file}: stage {:?} grew", s.stage);
            }
        }
    }
}

#[test]
fn small_config_elides_most_fixtures() {
    let elided: Vec<&str> = FIXTURES
        .iter()
        .filter(|(f, t)| {
            run(t, &fixture(f), &small(), Some(STASH)).elided.is_some() && !f.is_empty()
        })
        .map(|(f, _)| *f)
        .collect();
    assert!(elided.contains(&"cargo_test_fail.txt"), "{elided:?}");
    assert!(elided.contains(&"code_search_hits.txt"), "{elided:?}");
    assert!(elided.contains(&"glob_files.txt"), "{elided:?}");
    assert!(elided.contains(&"json_blob.json"), "{elided:?}");
}

#[test]
fn exact_tools_are_untouched() {
    let raw = fixture("cargo_build_error.txt") + "  trailing   \n\n\n\n\nx\n";
    for tool in [
        "read_files",
        "write_file",
        "str_replace",
        "agent",
        "send_message",
        "ask_user",
        "outline",
        "repo-memory__unfold",
    ] {
        assert_eq!(ToolClass::of(tool), ToolClass::Exact, "{tool}");
        let out = run(tool, &raw, &small(), Some(STASH));
        assert_eq!(out.text, raw, "{tool}");
        assert!(out.stages.is_empty() && out.elided.is_none(), "{tool}");
    }
}

#[test]
fn tool_classes() {
    for (tool, class) in [
        ("run_terminal_command", ToolClass::Exec),
        ("task_output", ToolClass::Exec),
        ("code_search", ToolClass::Search),
        ("glob", ToolClass::Search),
        ("read_url", ToolClass::Web),
        ("web_search", ToolClass::Web),
        ("craft_call", ToolClass::Mcp),
        ("rust__call", ToolClass::Mcp),
        ("roblox__call", ToolClass::Mcp),
        ("computer__call", ToolClass::Mcp),
        ("craft__craft_find", ToolClass::Mcp),
        ("repo-memory__mem_search", ToolClass::Mcp),
        // Unknown `<server>__<tool>`: normalize only, never a lossy stage.
        ("gemini-subagent__gemini_subagent", ToolClass::Other),
        ("newserver__dump_logs", ToolClass::Other),
        ("brand_new_tool", ToolClass::Other),
        ("", ToolClass::Other),
    ] {
        assert_eq!(ToolClass::of(tool), class, "{tool}");
    }
}

#[test]
fn normalize_per_class() {
    let raw = "\x1b[1m\x1b[31mred\x1b[0m  \r\nok \x1b]0;title\x07done\x1b(B\n\n\n\n\nend\n";
    assert_eq!(normalize(ToolClass::Exec, raw), "red\nok done\n\nend\n");
    assert_eq!(normalize(ToolClass::Mcp, raw), "red\nok done\n\nend\n");
    assert_eq!(normalize(ToolClass::Web, raw), "red\nok done\n\nend\n");
    // Search and Other: ANSI only, whitespace and CR stay.
    assert_eq!(
        normalize(ToolClass::Search, raw),
        "red  \r\nok done\n\n\n\n\nend\n"
    );
    assert_eq!(
        normalize(ToolClass::Other, raw),
        "red  \r\nok done\n\n\n\n\nend\n"
    );
    assert_eq!(normalize(ToolClass::Exact, raw), raw);
    // CR last frame is Exec only.
    assert_eq!(normalize(ToolClass::Exec, "a\rb\r\rc\n"), "c\n");
    assert_eq!(normalize(ToolClass::Mcp, "a\rb\n"), "a\rb\n");
    // OSC ended by ESC \, malformed sequences stay.
    assert_eq!(
        normalize(ToolClass::Exec, "\x1b]8;;http://x\x1b\\link\n"),
        "link\n"
    );
    assert_eq!(normalize(ToolClass::Exec, "a\x1b[31"), "a\x1b[31");
    // Two blank lines stay, three become one.
    assert_eq!(normalize(ToolClass::Exec, "a\n\n\nb\n"), "a\n\n\nb\n");
    assert_eq!(normalize(ToolClass::Exec, "a\n\n\n\nb\n"), "a\n\nb\n");
}

#[test]
fn normalize_fixtures_strip_ansi_and_redraws() {
    let build = run(
        "run_terminal_command",
        &fixture("cargo_build_error.txt"),
        &Config::default(),
        None,
    );
    assert!(!build.text.contains('\x1b'));
    assert!(build.text.contains("error[E0308]: mismatched types"));
    assert_eq!(build.stages[0].stage, Stage::Normalize);
    let bar = run(
        "task_output",
        &fixture("cr_progress.txt"),
        &Config::default(),
        None,
    );
    assert!(!bar.text.contains('\r'));
    assert!(bar.text.contains("100%[===================>]  3.7 MB/s"));
    assert!(!bar.text.contains("  5%["));
    assert!(bar.text.contains("[4/4] unpack docs") && !bar.text.contains("[1/4]"));
    let npm = run(
        "run_terminal_command",
        &fixture("npm_install.txt"),
        &Config::default(),
        None,
    );
    assert!(npm.text.lines().all(|l| l == l.trim_end()));
    assert!(!npm.text.contains("\n\n\n\n"));
}

#[test]
fn collapse_runs_and_inverse() {
    assert_eq!(collapse("a\na\na\nb\n"), "a\n[x3 identical lines]\nb\n");
    assert_eq!(collapse("a\na\nb\n"), "a\na\nb\n");
    assert_eq!(collapse("x\nx\nx\nx\nx\n"), "x\n[x5 identical lines]\n");
    assert_eq!(collapse("b\nx\nx\nx"), "b\nx\n[x3 identical lines]");
    for case in [
        "a\na\na\nb\n",
        "a\na\nb\n",
        "x\nx\nx\nx\nx\n",
        "b\nx\nx\nx",
        "x\nx\nx",
        "",
        "\n\n\n\n",
        "a\na\na\nb\nb\nb\nb\nc\nc\n",
        "no trailing\nrun\nrun\nrun",
    ] {
        assert_eq!(expand(&collapse(case)), case, "{case:?}");
    }
    for (file, _) in FIXTURES {
        let raw = fixture(file);
        assert_eq!(expand(&collapse(&raw)), raw, "{file}");
    }
    assert!(collapse(&fixture("repeat_log.txt")).contains("[x60 identical lines]"));
}

#[test]
fn collapse_refuses_marker_shaped_line() {
    let raw = "a\na\na\na\n[x7 identical lines]\n";
    assert_eq!(collapse(raw), raw);
    let out = run("run_terminal_command", raw, &Config::default(), None);
    assert_eq!(out.text, raw);
}

#[test]
fn collapse_stage_needs_to_pay() {
    // 3 short identical lines: the marker costs as much as it saves.
    let raw = "z\nz\nz\nsome other line that is long enough to dilute the saving\n";
    let out = run("run_terminal_command", raw, &Config::default(), None);
    assert_eq!(out.text, raw);
    assert!(out.stages.is_empty());
    let out = run(
        "run_terminal_command",
        &fixture("repeat_log.txt"),
        &Config::default(),
        None,
    );
    assert!(out.stages.iter().any(|s| s.stage == Stage::Collapse));
    assert!(
        out.text
            .contains("connection refused: 127.0.0.1:5432\n[x60 identical lines]\n")
    );
}

#[test]
fn needle_shapes() {
    for yes in [
        "error: could not compile `demo-core`",
        "error[E0308]: mismatched types",
        "test eval::case_4 ... FAILED",
        "thread 'x' panicked at src/a.rs:1:2:",
        "Traceback (most recent call last):",
        "java.lang.NullPointerException: boom",
        "fatal: not a git repository",
        "npm ERR! code ERESOLVE",
        "assertion failed: x > 1",
        "assertion `left == right` failed: expected 4",
        "2026-01-01T00:00:09Z ERROR worker died",
    ] {
        assert!(is_needle(yes), "{yes}");
    }
    for no in [
        "use thiserror::Error;",
        "mod error_handler.rs",
        "src/error_handler.rs:12:fn handle() {}",
        "let terror = 1;",
        "ExceptionHandler.rs",
        "Compiling demo-core v0.3.0",
        "",
    ] {
        assert!(!is_needle(no), "{no}");
    }
}

fn marker_line(out: &str) -> &str {
    out.lines()
        .find(|l| l.starts_with("[elided "))
        .expect("marker line")
}

#[test]
fn elide_error_fixture_keeps_head_tail_needles() {
    let raw = fixture("cargo_test_fail.txt");
    let cfg = Config {
        elide_tokens: 500,
        ..Config::default()
    };
    let out = run("run_terminal_command", &raw, &cfg, Some(STASH));
    let src: Vec<&str> = raw.lines().collect();
    let got: Vec<&str> = out.text.lines().collect();
    assert_eq!(&got[..40], &src[..40]);
    assert_eq!(&got[got.len() - 30..], &src[src.len() - 30..]);
    assert!(got[40].starts_with("[elided "));
    let middle: Vec<&str> = got[41..got.len() - 30].to_vec();
    assert_eq!(
        middle,
        [
            "test eval::case_4 ... FAILED",
            "test infer::case_7 ... FAILED"
        ]
    );
    assert!(out.stages.iter().any(|s| s.stage == Stage::Elide));
    let hash = &out.elided.as_ref().expect("elided").hash12;
    let m = marker_line(&out.text);
    assert!(
        m.contains(&format!(
            "full output: stash/{hash}.log; read it with read_files offset/limit or code_search]"
        )),
        "{m}"
    );
    assert!(m.starts_with("[elided 52 lines, "), "{m}");
    assert!(!m.contains("more error lines"));
}

#[test]
fn elide_full_and_hash_come_from_raw_input() {
    let raw = fixture("cargo_build_error.txt");
    let out = run("run_terminal_command", &raw, &small(), Some(STASH));
    let e = out.elided.expect("elided");
    assert_eq!(e.full, raw);
    let digest = Sha256::digest(raw.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(e.hash12, hex[..12]);
    assert!(out.text.contains(&format!("stash/{}.log", e.hash12)));
    // Trailing separator on the dir does not double up.
    let out2 = run("run_terminal_command", &raw, &small(), Some("stash/"));
    assert!(out2.text.contains(&format!("stash/{}.log", e.hash12)));
}

/// Output = the first `keep` input lines, then one marker line; no middle line, no rescue.
fn assert_prefix_cut(raw: &str, out: &Output, keep: usize, dropped: usize, more: usize) {
    let src: Vec<&str> = raw.lines().collect();
    let got: Vec<&str> = out.text.lines().collect();
    assert_eq!(got.len(), keep + 1, "{}", out.text);
    assert_eq!(&got[..keep], &src[..keep]);
    let m = got[keep];
    assert!(m.starts_with(&format!("[elided {dropped} lines, ")), "{m}");
    assert_eq!(marker_k(&out.text), more, "{m}");
    assert!(out.elided.is_some());
}

#[test]
fn elide_real_code_search_output_is_a_prefix_without_rescue() {
    // Real shape: `Found N matches`, then `<path>:` and `  Line N: <content>` per file.
    let raw = fixture("code_search_hits.txt");
    let out = run("code_search", &raw, &small(), Some(STASH));
    assert_prefix_cut(&raw, &out, 18, raw.lines().count() - 18, 3);
    for rescued in ["error: route table", "fatal: retry budget", "tail needle"] {
        assert!(
            !out.text.contains(rescued),
            "{rescued} rescued from the middle"
        );
    }
}

#[test]
fn elide_real_glob_output_is_a_prefix() {
    let raw = fixture("glob_files.txt");
    assert!(raw.lines().count() >= 80);
    let out = run("glob", &raw, &small(), Some(STASH));
    assert_prefix_cut(&raw, &out, 18, raw.lines().count() - 18, 0);
}

#[test]
fn elide_raw_path_line_shape_is_a_prefix_for_exec_too() {
    let raw: String = (1..=40)
        .map(|i| match i {
            25 => "src/a.rs:25:    // error: boom\n".to_owned(),
            _ => {
                format!("src/a.rs:{i}:    let value_{i} = compute_something_long(&context, {i});\n")
            }
        })
        .collect();
    let out = run("run_terminal_command", &raw, &small(), Some(STASH));
    assert_prefix_cut(&raw, &out, 18, 22, 1);
}

#[test]
fn elide_prefix_with_nothing_to_drop_is_a_no_op() {
    // <= head + tail lines: no 0-line marker, the text stays whole.
    let rows = |n: usize| -> String {
        (1..=n)
            .map(|i| format!("  Line {i}: let value = compute_something_long(&context, {i});\n"))
            .collect()
    };
    let cfg = Config {
        elide_tokens: 5,
        ..Config::default()
    };
    for (tool, raw) in [("code_search", rows(30)), ("glob", rows(70))] {
        let out = run(tool, &raw, &cfg, Some(STASH));
        assert_eq!(out.text, raw, "{tool}");
        assert!(
            out.elided.is_none() && !out.text.contains("[elided"),
            "{tool}"
        );
    }
    let raw: String = (1..=30)
        .map(|i| {
            format!("src/a.rs:{i}:    let value_{i} = compute_something_long(&context, {i});\n")
        })
        .collect();
    let out = run("run_terminal_command", &raw, &cfg, Some(STASH));
    assert!(
        out.elided.is_none() && !out.text.contains("[elided"),
        "{}",
        out.text
    );
}

#[test]
fn elide_needs_a_stash_dir_and_a_threshold() {
    let raw = fixture("cargo_test_fail.txt");
    let none = run("run_terminal_command", &raw, &small(), None);
    assert!(none.elided.is_none() && none.stages.iter().all(|s| s.stage != Stage::Elide));
    assert_eq!(none.text, raw);
    let off = Config {
        elide_tokens: 0,
        ..small()
    };
    assert!(
        run("run_terminal_command", &raw, &off, Some(STASH))
            .elided
            .is_none()
    );
    let high = Config {
        elide_tokens: 1_000_000,
        ..small()
    };
    assert!(
        run("run_terminal_command", &raw, &high, Some(STASH))
            .elided
            .is_none()
    );
    // Web and Other are never elided.
    assert!(
        run("read_url", &raw, &small(), Some(STASH))
            .elided
            .is_none()
    );
    assert!(
        run("brand_new_tool", &raw, &small(), Some(STASH))
            .elided
            .is_none()
    );
}

#[test]
fn elide_skipped_when_it_saves_under_ten_percent() {
    let raw: String = (0..75)
        .map(|i| format!("row {i} value {}\n", i * 7919))
        .collect();
    let cfg = Config {
        elide_tokens: 10,
        ..Config::default()
    };
    let out = run("run_terminal_command", &raw, &cfg, Some(STASH));
    assert!(out.elided.is_none(), "{}", out.text);
    assert_eq!(out.text, raw);
}

#[test]
fn elide_ignores_names_that_hold_a_needle_word_and_counts_capped_needles() {
    let mut lines: Vec<String> = (0..300)
        .map(|i| format!("noise line number {i} with filler words"))
        .collect();
    lines[100] = "use thiserror::Error;".into();
    for (n, i) in (120..220).enumerate() {
        lines[i] = format!("error: failure number {n}");
    }
    let raw = lines.join("\n") + "\n";
    let cfg = Config {
        elide_tokens: 100,
        needle_lines: 5,
        ..Config::default()
    };
    let out = run("run_terminal_command", &raw, &cfg, Some(STASH));
    assert!(!out.text.contains("thiserror"));
    assert!(out.text.contains("error: failure number 0\n"));
    assert!(out.text.contains("error: failure number 4\n"));
    assert!(!out.text.contains("error: failure number 5\n"));
    assert!(
        marker_line(&out.text).ends_with("; 95 more error lines in the stash]"),
        "{}",
        marker_line(&out.text)
    );
    assert!(needles_survive(&raw, &out.text));
}

#[test]
fn guards() {
    assert!(pays(100, 90));
    assert!(!pays(100, 91));
    assert!(pays(0, 0));
    assert!(never_worse("abcd", "abcd", &tok));
    assert!(never_worse("abcdefgh", "abc", &tok));
    assert!(!never_worse("abcd", "abcde", &tok));
    // Fewer tokens but more bytes: not never-worse.
    assert!(!never_worse(
        "aaaa",
        "\u{20ac}\u{20ac}\u{20ac}\u{20ac}",
        &|s: &str| s.chars().count() / 4
    ));
    let before = "ok\nerror: one\nerror: two\nok\n";
    assert!(needles_survive(before, before));
    assert!(!needles_survive(before, "ok\nok\n"));
    let marker = "[elided 2 lines, 9 tokens; full output: s/abc.log; read it with read_files offset/limit or code_search; 2 more error lines in the stash]";
    assert!(needles_survive(before, &format!("ok\n{marker}\nok\n")));
    let short = "[elided 2 lines, 9 tokens; full output: s/abc.log; read it with read_files offset/limit or code_search; 1 more error lines in the stash]";
    assert!(!needles_survive(before, &format!("ok\n{short}\nok\n")));
    let bare = "[elided 2 lines, 9 tokens; full output: s/abc.log; read it with read_files offset/limit or code_search]";
    assert!(!needles_survive(before, &format!("ok\n{bare}\nok\n")));
    assert!(needles_survive("no needles here\n", "nothing\n"));
}

#[test]
fn defaults_match_the_design() {
    let c = Config::default();
    assert_eq!(
        (c.elide_tokens, c.head_lines, c.tail_lines, c.needle_lines),
        (4000, 40, 30, 40)
    );
    assert!(c.normalize && c.collapse && c.filters);
}
#[test]
fn compact_is_idempotent_when_elide_makes_identical_needles_adjacent() {
    let needle = "error: connection to upstream payments-gateway timed out after 30s";
    let lines: Vec<String> = (0..220)
        .map(|i| match i {
            40..=150 if i % 9 == 0 => needle.to_owned(),
            _ => format!("worker {i} processed batch {} without incident", i * 31),
        })
        .collect();
    let raw = lines.join("\n") + "\n";
    let cfg = Config {
        elide_tokens: 150,
        head_lines: 10,
        tail_lines: 8,
        needle_lines: 20,
        ..Config::default()
    };
    for tool in ["run_terminal_command", "craft_call"] {
        let once = run(tool, &raw, &cfg, Some(STASH));
        assert!(once.elided.is_some(), "{tool}: elide did not run");
        assert!(once.text.contains(needle));
        let twice = run(tool, &once.text, &cfg, Some(STASH));
        assert_eq!(twice.text, once.text, "{tool}: not idempotent");
        assert!(
            twice.stages.is_empty() && twice.elided.is_none(),
            "{tool}: {:?}",
            twice.stages
        );
    }
}

#[test]
fn expand_treats_degenerate_markers_as_text() {
    // Must not panic (`n - 1` underflow on x0).
    assert_eq!(
        expand("a\n[x0 identical lines]\nb"),
        "a\n[x0 identical lines]\nb"
    );
    assert_eq!(
        expand("a\n[x1 identical lines]\nb"),
        "a\n[x1 identical lines]\nb"
    );
    assert_eq!(expand("[x5 identical lines]\nz"), "[x5 identical lines]\nz");
    assert_eq!(expand("a\n[x3 identical lines]"), "a\na\na");
    // collapse refuses such input, so nothing round-trips wrongly.
    let odd = "a\na\na\na\n[x1 identical lines]\n";
    assert_eq!(collapse(odd), odd);
}

#[test]
fn needle_gaps() {
    for yes in [
        "TypeError: x is not a function",
        "ValueError: invalid literal for int()",
        "    KeyError: 'name'",
        "FAIL src/app.test.js",
        "FAIL",
        "FAIL tests/test_a.py::test_one",
    ] {
        assert!(is_needle(yes), "{yes}");
    }
    for no in [
        "use thiserror::Error;",
        "mod error_handler.rs",
        "PASS src/app.test.js",
        "  FAILURE_COUNT = 0",
        "the FAIL word inside a line",
        "const MyErrors = [];",
    ] {
        assert!(!is_needle(no), "{no}");
    }
}

#[test]
fn thai_and_emoji_lines_do_not_panic() {
    let mut lines: Vec<String> = (0..120)
        .map(|i| {
            format!(
                "\x1b[32m\u{e1a}\u{e23}\u{e23}\u{e17}\u{e31}\u{e14} {i} \u{1f680}\u{2705}\x1b[0m  "
            )
        })
        .collect();
    lines[60] = "\u{e02}\u{e49}\u{e2d}\u{e1c}\u{e34}\u{e14}\u{e1e}\u{e25}\u{e32}\u{e14} error: \u{1f4a5} \x1b[31mboom".into();
    let raw = lines.join("\r\n") + "\r\n";
    let cfg = Config {
        elide_tokens: 50,
        head_lines: 5,
        tail_lines: 5,
        needle_lines: 3,
        ..Config::default()
    };
    for tool in [
        "run_terminal_command",
        "craft_call",
        "code_search",
        "read_url",
        "brand_new_tool",
    ] {
        let out = run(tool, &raw, &cfg, Some(STASH));
        assert!(!out.text.contains('\x1b'), "{tool}");
        assert!(out.text.contains('\u{1f680}'), "{tool}");
        assert_eq!(
            run(tool, &out.text, &cfg, Some(STASH)).text,
            out.text,
            "{tool}"
        );
    }
}

fn run_cmd(command: &str, text: &str, cfg: &Config, stash: Option<&str>) -> Output {
    let input = Input {
        tool: "run_terminal_command",
        class: ToolClass::Exec,
        command: Some(command),
        text,
        stash_dir: stash,
    };
    compact(&input, cfg, &tok)
}

fn filter_stages(out: &Output) -> Vec<&'static str> {
    out.stages
        .iter()
        .filter_map(|s| match s.stage {
            Stage::Filter(label) => Some(label),
            _ => None,
        })
        .collect()
}

/// Lines of `text` from the first one containing `start` up to (not including) the first later
/// line starting with `end`, or the first blank line when `end` is `None` (end of text if none).
/// `Some("")` ends at the very next line: the span is the one line.
fn span(text: &str, start: &str, end: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines
        .iter()
        .position(|l| l.contains(start))
        .unwrap_or_else(|| panic!("no line starts with {start:?}"));
    let to = lines[from + 1..]
        .iter()
        .position(|l| end.map_or(l.is_empty(), |e| l.starts_with(e)))
        .map_or(lines.len(), |i| from + 1 + i);
    lines[from..to].join("\n") + "\n"
}

#[test]
fn command_parse_table() {
    let some = |p: &str, s: Option<&str>| Some((p.to_owned(), s.map(str::to_owned)));
    for (command, want) in [
        ("git status", some("git", Some("status"))),
        ("cd /work/demo && git status", some("git", Some("status"))),
        ("cd a; cd b && cargo test -p x", some("cargo", Some("test"))),
        ("pushd web && npm ci", some("npm", Some("ci"))),
        ("git status && git diff", None),
        ("cargo build; cargo test", None),
        ("cargo build || echo failed", None),
        ("git log | head -20", None),
        ("cargo test | tail", None),
        (
            "\"$USERPROFILE/.cargo/bin/cargo.exe\" test -p common",
            some("cargo", Some("test")),
        ),
        ("'C:\\tools\\Cargo.CMD' build", some("cargo", Some("build"))),
        ("python -m pytest -q", some("pytest", None)),
        ("python3 -m pytest tests/", some("pytest", None)),
        ("py -m pytest", some("pytest", None)),
        ("python script.py", some("python", Some("script.py"))),
        ("$C test", None),
        ("\"$C\" test", None),
        ("git -C web --no-pager log -5", some("git", Some("log"))),
        ("git -c core.pager=cat status", some("git", Some("status"))),
        (
            "cargo +nightly build --release",
            some("cargo", Some("build")),
        ),
        ("RUST_LOG=debug cargo test", some("cargo", Some("test"))),
        ("A=1 B=two cargo check", some("cargo", Some("check"))),
        ("cargo test 2>&1", some("cargo", Some("test"))),
        ("cargo test -p x 2>&1 >out.txt", some("cargo", Some("test"))),
        ("cargo test > out.txt 2>&1", some("cargo", Some("test"))),
        ("docker buildx build .", some("docker", Some("buildx"))),
        ("(cd x && cargo test)", None),
        ("echo $(git status)", None),
        ("cargo build &", None),
        ("cargo \"test", None),
        ("", None),
        ("   ", None),
    ] {
        let got = parse(command).map(|c| (c.program, c.sub));
        assert_eq!(got, want, "{command:?}");
    }
    // The argument tail starts after the subcommand.
    let c = parse("git -C web log --oneline -5").unwrap();
    assert_eq!(c.args, ["--oneline", "-5"]);
    assert_eq!(parse("pytest -q tests/").unwrap().args, ["-q", "tests/"]);
}

#[test]
fn filter_selection_table() {
    for (command, want) in [
        ("git status", Some("git_status")),
        ("git status -uno", Some("git_status")),
        ("git status -s", None),
        ("git status -sb", None),
        ("git status --short", None),
        ("git status --porcelain=v1", None),
        ("git diff", Some("git_diff")),
        ("git diff HEAD~3 -- src", Some("git_diff")),
        ("git diff --stat", None),
        ("git diff --name-only", None),
        ("git diff --numstat", None),
        ("git log", Some("git_log")),
        ("git log -8", Some("git_log")),
        ("git -C x log", Some("git_log")),
        ("git log --oneline", None),
        ("git log --format=%h", None),
        ("git log -p", None),
        ("git log --graph", None),
        ("git show", None),
        ("gh pr list", None),
        ("cargo build", Some("cargo_build")),
        ("cargo b", Some("cargo_build")),
        ("cargo check", Some("cargo_build")),
        ("cargo c", Some("cargo_build")),
        ("cargo clippy", Some("cargo_build")),
        ("cargo test", Some("cargo_test")),
        ("cargo t", Some("cargo_test")),
        ("cargo run", None),
        ("cargo fmt", None),
        ("pytest -q", Some("pytest")),
        ("py.test", Some("pytest")),
        ("python -m pytest", Some("pytest")),
        ("python -m http.server", None),
        ("npm install", Some("npm_install")),
        ("npm i", Some("npm_install")),
        ("npm ci", Some("npm_install")),
        ("npm add x", Some("npm_install")),
        ("npm run build", None),
        ("pnpm install", Some("npm_install")),
        ("pnpm add x", Some("npm_install")),
        ("pnpm ci", None),
        ("pnpm run build", None),
        ("docker build .", Some("docker_build")),
        ("docker buildx build .", Some("docker_build")),
        ("docker buildx ls", None),
        ("docker run x", None),
    ] {
        let got = parse(command).and_then(|c| select(&c)).map(|f| f.name);
        assert_eq!(got, want, "{command:?}");
    }
}

#[test]
fn vcs_owner_rule_reads_the_parsed_program() {
    for yes in [
        "git log",
        "cd /work/demo && git log -5",
        "git -C web log",
        "gh pr view 3",
        "glab mr list",
        "hg log",
        "jj log",
        "GIT_PAGER=cat git log",
        "\"C:/Program Files/Git/cmd/git.exe\" log",
    ] {
        assert!(is_vcs(yes), "{yes}");
    }
    for no in [
        "cargo test",
        "cat git.log",
        "git log | head",
        "git log && cargo test",
        "$G log",
        "",
    ] {
        assert!(!is_vcs(no), "{no}");
    }
}

type Case = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    usize,
    &'static [(&'static str, Option<&'static str>)],
);

/// (fixture, command, filter, lossy, saved-% floor, blocks that must survive verbatim).
const FILTER_CASES: [Case; 13] = [
    ("git_status.txt", "git status", "git_status", false, 20, &[]),
    (
        "git_diff.txt",
        "git diff HEAD~3",
        "git_diff",
        false,
        10,
        &[
            (
                "@@ -114,10 +114,14 @@",
                Some("diff --git a/crates/harness/src/policy_guard.rs"),
            ),
            (
                "@@ -315,6 +320,7 @@",
                Some("diff --git a/crates/harness/tests"),
            ),
            ("@@ -202,7 +202,8 @@", Some("diff --git a/docs/harness.md")),
            ("@@ -305,7 +305,8 @@", Some("diff --git a/tests/smoke")),
        ],
    ),
    ("git_log.txt", "git log -8", "git_log", true, 20, &[]),
    (
        "cargo_build_deps_error.txt",
        "cargo build",
        "cargo_build",
        true,
        20,
        &[
            ("error[E0308]", None),
            ("error[E0599]", None),
            ("warning: unused variable", None),
            ("Some errors have detailed explanations", None),
            ("error: could not compile", None),
        ],
    ),
    (
        "cargo_test_fail.txt",
        "cargo test -p demo-core",
        "cargo_test",
        true,
        20,
        &[
            ("---- eval::case_4 stdout ----", None),
            ("---- infer::case_7 stdout ----", None),
            ("failures:", Some("error: test failed")),
            ("test result: FAILED", None),
            ("error: test failed", None),
            ("test eval::case_4 ... FAILED", Some("")),
            ("test infer::case_7 ... FAILED", Some("")),
            ("Running unittests", Some("")),
        ],
    ),
    (
        "cargo_test_pass.txt",
        "cargo test -p common --test all efficiency",
        "cargo_test",
        true,
        20,
        &[
            ("test result: ok. 25 passed", None),
            ("Running unittests", Some("")),
            ("Doc-tests common", Some("")),
        ],
    ),
    (
        "cargo_clippy_warn.txt",
        "cargo clippy -p common --lib",
        "cargo_build",
        true,
        20,
        &[
            ("warning: expression can be simplified", None),
            ("warning: this `if` can be collapsed", None),
            ("warning: this function has too many arguments", None),
            ("warning: `memory` (lib) generated 1 warning", Some("")),
            ("Finished `dev` profile", None),
        ],
    ),
    (
        "pytest_fail.txt",
        "pytest tests/",
        "pytest",
        true,
        20,
        &[
            ("collected 64 items", Some("")),
            ("tests/test_parser.py ....F.....", Some("")),
            ("tests/test_store.py ..E.........", Some("")),
            (
                "=================================== ERRORS",
                Some("=================================== FAILURES"),
            ),
            (
                "=================================== FAILURES",
                Some("=========================== short test summary info"),
            ),
            ("=========================== short test summary info", None),
        ],
    ),
    (
        "pytest_verbose_pass.txt",
        "python -m pytest -v",
        "pytest",
        true,
        20,
        &[
            ("collecting ... collected 18 items", None),
            ("============================== 18 passed", None),
        ],
    ),
    (
        // Hand-written with 12 `npm http fetch` lines (not in the D4 drop list): 11% saved.
        "npm_install.txt",
        "npm install",
        "npm_install",
        true,
        10,
        &[("npm ERR! code ERESOLVE", None)],
    ),
    (
        "npm_install_error.txt",
        "npm install",
        "npm_install",
        true,
        20,
        &[("npm error code ERESOLVE", None)],
    ),
    (
        "npm_install_ok.txt",
        "npm ci",
        "npm_install",
        true,
        20,
        &[
            ("npm warn peer", None),
            ("added 612 packages", None),
            ("3 moderate severity vulnerabilities", None),
        ],
    ),
    (
        "pnpm_install.txt",
        "cd web && pnpm install",
        "npm_install",
        true,
        20,
        &[
            ("Packages: +612", Some("")),
            (
                "Progress: resolved 612, reused 420, downloaded 192, added 612, done",
                Some(""),
            ),
            (" WARN  Issues with peer dependencies found", Some("")),
            ("Done in 14.2s", None),
        ],
    ),
];

/// The docker case is separate: it needs the step blocks, which end at a `------` line.
const DOCKER: Case = (
    "docker_build_error.txt",
    "docker build -t demo .",
    "docker_build",
    true,
    20,
    &[
        ("#10 [6/6] RUN npm run build", Some("------")),
        (" > [6/6] RUN npm run build:", Some("Dockerfile:9")),
        ("Dockerfile:9", None),
        ("#4 [1/6] FROM", Some("#4 resolve")),
    ],
);

fn check_case(case: &Case) {
    let (file, command, name, lossy, floor, blocks) = *case;
    let raw = fixture(file);
    let norm = normalize(ToolClass::Exec, &raw);
    let out = run_cmd(command, &raw, &Config::default(), Some(STASH));
    let (before, after) = (tok(&norm), tok(&out.text));
    let saved = (before - after.min(before)) * 100 / before;
    assert!(
        saved >= floor,
        "{file}: raw {} normalized {before} sent {after} saved {saved}% < {floor}%",
        tok(&raw)
    );
    assert_eq!(
        filter_stages(&out),
        [format!("filter:{name}").as_str()],
        "{file}"
    );
    for (start, end) in blocks {
        let block = span(&norm, start, *end);
        assert!(
            out.text.contains(&block),
            "{file}: block {start:?} not verbatim in the output:\n{block}\n---\n{}",
            out.text
        );
    }
    // Every needle line of the input is still in the output.
    assert_needles(file, ToolClass::Exec, &raw, &out.text);
    let markers: Vec<&str> = out
        .text
        .lines()
        .filter(|l| l.starts_with("[filter "))
        .collect();
    if lossy {
        let e = out
            .elided
            .as_ref()
            .unwrap_or_else(|| panic!("{file}: no stash"));
        assert_eq!(e.full, raw, "{file}: stash holds the raw text");
        assert_eq!(markers.len(), 1, "{file}: {markers:?}");
        let m = markers[0];
        assert!(m.starts_with(&format!("[filter {name}: ")), "{file}: {m}");
        assert!(m.contains(" lines not shown"), "{file}: {m}");
        assert!(
            m.ends_with(&format!("; full output: {STASH}/{}.log]", e.hash12)),
            "{file}: {m}"
        );
        assert_eq!(
            out.text.lines().last(),
            Some(m),
            "{file}: marker is the last line"
        );
    } else {
        assert!(
            out.elided.is_none(),
            "{file}: lossless filter wrote a stash"
        );
        assert!(markers.is_empty(), "{file}: {markers:?}");
    }
    // Idempotent: the output of a filter is not filtered again.
    let again = run_cmd(command, &out.text, &Config::default(), Some(STASH));
    assert_eq!(again.text, out.text, "{file}: not idempotent");
    assert!(
        again.stages.is_empty() && again.elided.is_none(),
        "{file}: {:?}",
        again.stages
    );
    // Deterministic.
    assert_eq!(
        run_cmd(command, &raw, &Config::default(), Some(STASH)),
        out,
        "{file}"
    );
}

#[test]
fn every_filter_fixture_saves_keeps_its_failure_blocks_and_is_idempotent() {
    for case in &FILTER_CASES {
        check_case(case);
    }
    check_case(&DOCKER);
}

#[test]
fn every_filter_has_a_fixture() {
    let used: std::collections::BTreeSet<&str> =
        FILTER_CASES.iter().chain([&DOCKER]).map(|c| c.2).collect();
    assert_eq!(
        used.into_iter().collect::<Vec<_>>(),
        [
            "cargo_build",
            "cargo_test",
            "docker_build",
            "git_diff",
            "git_log",
            "git_status",
            "npm_install",
            "pytest"
        ]
    );
}

#[test]
fn git_filters_keep_what_the_model_needs() {
    let norm = |f: &str| normalize(ToolClass::Exec, &fixture(f));
    // status: every branch and file line, no hint, no blank line.
    let raw = norm("git_status.txt");
    let out = run_cmd("git status", &raw, &Config::default(), None).text;
    let kept: Vec<&str> = raw
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with("  (use \"git "))
        .collect();
    assert_eq!(out.lines().collect::<Vec<_>>(), kept);
    // diff: only index lines and the same-path ---/+++ pair go; hunks, new/deleted markers stay.
    let raw = norm("git_diff.txt");
    let out = run_cmd("git diff", &raw, &Config::default(), None).text;
    let count = |t: &str, f: &dyn Fn(&str) -> bool| t.lines().filter(|l| f(l)).count();
    let shape = |l: &str| l.starts_with("diff --git ") || l.starts_with("@@");
    assert_eq!(count(&raw, &shape), count(&out, &shape));
    let body = |l: &str| {
        (l.starts_with('+') || l.starts_with('-') || l.is_empty())
            && !l.starts_with("+++ ")
            && !l.starts_with("--- ")
    };
    assert_eq!(count(&raw, &body), count(&out, &body));
    assert_eq!(count(&out, &|l| l.starts_with("index ")), 0);
    assert_eq!(
        count(&out, &|l| l.starts_with("+++ ") || l.starts_with("--- ")),
        0
    );
    // A new file and a rename keep their `/dev/null` and `rename` lines.
    // (`+++ b/new.txt` repeats the path of the `diff --git` line, so it goes with the index line.)
    let odd = "diff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..e69de29\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\ndiff --git a/old.txt b/moved.txt\nsimilarity index 90%\nrename from old.txt\nrename to moved.txt\nindex 1111111..2222222 100644\n--- a/old.txt\n+++ b/moved.txt\n@@ -1 +1 @@\n-a\n+b\n";
    let out = run_cmd("git diff", odd, &Config::default(), None).text;
    for keep in [
        "new file mode 100644",
        "--- /dev/null",
        "diff --git a/new.txt b/new.txt",
        "similarity index 90%",
        "rename from old.txt",
        "rename to moved.txt",
        "--- a/old.txt",
        "+++ b/moved.txt",
    ] {
        assert!(out.lines().any(|l| l == keep), "{keep}: {out}");
    }
    assert!(!out.lines().any(|l| l.starts_with("index ")), "{out}");
    // log: one line per commit, bodies kept, no email, no time of day.
    let raw = norm("git_log.txt");
    let out = run_cmd("git log -8", &raw, &Config::default(), Some(STASH)).text;
    assert_eq!(out.lines().filter(|l| l.starts_with("commit ")).count(), 0);
    for want in [
        "824291300f70 2026-11-29 Sun: bot: models card shows one role, no Reject/role select",
        "69642c423daa 2026-11-29 Sun: fix(work): board sync keeps other scopes' type icons/layouts, caches types per project, records store-write errors (WS.W1 review)",
        "    Types upsert keeps a stored icon/layout when a scope did not see the type; workitemtypes, process id,",
        "9642c1a67d84 2026-11-28 Sun: TODO: CG.6 ticked with the corrected root cause (turn-end ref delete plus git_bytes pipe deadlock) and test results.",
    ] {
        assert!(out.lines().any(|l| l == want), "{want}\n---\n{out}");
    }
    assert!(!out.contains('@') && !out.contains("00:44:36"), "{out}");
    // A merge commit keeps its `Merge:` line; a `Signed-off-by` trailer goes.
    let merge = "commit 0123456789abcdef0123456789abcdef01234567 (HEAD -> main)\nMerge: 1111111 2222222\nAuthor: A B <a@x.test>\nDate:   Mon Jan 5 10:00:00 2026 +0000\n\n    Merge branch 'x'\n\n    Signed-off-by: A B <a@x.test>\n";
    let out = run_cmd("git log", merge, &Config::default(), Some(STASH)).text;
    assert!(
        out.starts_with(
            "0123456789ab (HEAD -> main) 2026-01-05 A B: Merge branch 'x'\nMerge: 1111111 2222222\n"
        ),
        "{out}"
    );
    assert!(!out.contains("Signed-off-by"), "{out}");
    // `--format=fuller` style headers: unknown shape, left whole.
    let fuller = merge.replace("Author:", "AuthorDate:");
    let out = run_cmd("git log", &fuller, &Config::default(), Some(STASH));
    assert!(filter_stages(&out).is_empty(), "{:?}", out.stages);
}

#[test]
fn git_line_ending_warnings_fold_into_one_line() {
    let w = |p: &str, a: &str, b: &str| {
        format!("warning: in the working copy of '{p}', {a} will be replaced by {b} the next time Git touches it
")
    };
    let raw = format!(
        "{}{}{}On branch main
  (use \"git add\" to update)
	modified:   a.rs
",
        w("a.rs", "LF", "CRLF"),
        w("b.rs", "LF", "CRLF"),
        w("c.rs", "CRLF", "LF")
    );
    let out = run_cmd("git status", &raw, &Config::default(), None).text;
    assert_eq!(out.matches("[3 CRLF warnings dropped]").count(), 1, "{out}");
    assert!(
        out.contains("modified:   a.rs") && !out.contains("working copy"),
        "{out}"
    );
}

#[test]
fn git_eol_warnings_fold_for_commit_and_add() {
    let w = |p: &str| {
        format!(
            "warning: in the working copy of '{p}', LF will be replaced by CRLF the next time Git touches it\n"
        )
    };
    let raw = format!(
        "{}{}{}{}[main abc1234] msg\n 1 file changed, 1 insertion(+)\n",
        w("a.rs"),
        w("b.rs"),
        w("c.rs"),
        w("d.rs")
    );
    let out = run_cmd("git commit -m msg", &raw, &Config::default(), None).text;
    assert_eq!(out.matches("[4 CRLF warnings dropped]").count(), 1, "{out}");
    assert!(
        out.contains("[main abc1234] msg")
            && out.contains(" 1 file changed")
            && !out.contains("working copy"),
        "{out}"
    );
    let plain = "[main abc1234] msg\n 1 file changed\n";
    let out = run_cmd("git add a.rs", plain, &Config::default(), None).text;
    assert_eq!(out.trim_end(), plain.trim_end(), "{out}");
}

#[test]
fn git_eol_warnings_fold_for_git_chain_only() {
    let w = |p: &str| {
        format!(
            "warning: in the working copy of '{p}', LF will be replaced by CRLF the next time Git touches it\n"
        )
    };
    let raw = format!(
        "{}{}[main abc1234] msg\n 1 file changed\n",
        w("a.rs"),
        w("b.rs")
    );
    for cmd in [
        "git add x && git commit -m y",
        "git add a b; git commit -m m",
        "cd x && git add a && git commit -m m",
        "git -C d add a && git commit -m m",
    ] {
        let out = run_cmd(cmd, &raw, &Config::default(), None).text;
        assert_eq!(
            out.matches("[2 CRLF warnings dropped]").count(),
            1,
            "{cmd}: {out}"
        );
        assert!(
            out.contains("[main abc1234] msg") && !out.contains("working copy"),
            "{cmd}: {out}"
        );
    }
    for cmd in [
        "cargo build && git add x",
        "git add x | cat",
        "git status && git log",
    ] {
        let out = run_cmd(cmd, &raw, &Config::default(), None).text;
        assert_eq!(out, raw, "{cmd}");
    }
}

#[test]
fn cargo_test_notes_when_every_binary_ran_zero_tests() {
    let bin = |n: u32| {
        format!(
            "   Compiling x v0.1.0 (/p)
   Compiling y v0.1.0 (/p)
   Compiling z v0.1.0 (/p)
     Running unittests src/lib.rs (target/debug/deps/x-1)

running {n} tests
{}
test result: ok. {n} passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s

",
            "test a ... ok
"
            .repeat(n as usize)
        )
    };
    let note = "note: 0 tests ran; the test filter matched nothing";
    let out = run_cmd(
        "cargo test zzz",
        &format!("{}{}", bin(0), bin(0)),
        &Config::default(),
        Some(STASH),
    )
    .text;
    assert!(out.contains(note), "{out}");
    let out = run_cmd(
        "cargo test",
        &format!("{}{}", bin(0), bin(1)),
        &Config::default(),
        Some(STASH),
    )
    .text;
    assert!(!out.contains(note), "{out}");
}

#[test]
fn cargo_test_note_survives_a_short_output_the_filter_gate_rejects() {
    let note = "note: 0 tests ran; the test filter matched nothing";
    let bare = "running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s
";
    let out = run_cmd("cargo test zzz", bare, &Config::default(), Some(STASH)).text;
    assert_eq!(out.matches(note).count(), 1, "{out}");
    let again = run_cmd("cargo test zzz", &out, &Config::default(), Some(STASH)).text;
    assert_eq!(again, out);
    let one = bare.replace("0 passed", "1 passed");
    assert!(
        !run_cmd("cargo test", &one, &Config::default(), Some(STASH))
            .text
            .contains(note)
    );
}

#[test]
fn a_filter_that_does_not_pay_leaves_the_text_whole() {
    // 4 progress lines in 29: under the 10% the guard asks for, so the text stays as normalized.
    let raw = fixture("cargo_build_error.txt");
    let out = run_cmd("cargo build", &raw, &Config::default(), Some(STASH));
    assert!(filter_stages(&out).is_empty(), "{:?}", out.stages);
    assert!(out.elided.is_none());
    assert_eq!(out.text, normalize(ToolClass::Exec, &raw));
}

#[test]
fn an_unrecognised_shape_is_left_to_the_other_stages() {
    let build_error = fixture("cargo_build_error.txt");
    for (command, text) in [
        (
            "git status",
            "fatal: not a git repository (or any of the parent directories): .git\n",
        ),
        ("git status", "M  src/a.rs\n?? notes.txt\n"),
        (
            "git diff",
            "fatal: ambiguous argument 'nope': unknown revision or path not in the working tree.\n",
        ),
        (
            "git log",
            "fatal: your current branch 'main' does not have any commits yet\n",
        ),
        ("cargo test", build_error.as_str()),
        (
            "cargo build",
            "error: could not find `Cargo.toml` in `/work` or any parent directory\n",
        ),
        ("pytest", "bash: pytest: command not found\n"),
        ("npm install", "bash: npm: command not found\n"),
        (
            "docker build .",
            "error during connect: Head \"http://%2F%2F.%2Fpipe%2Fdocker_engine/_ping\": open //./pipe/docker_engine: The system cannot find the file specified.\n",
        ),
    ] {
        let out = run_cmd(command, text, &Config::default(), Some(STASH));
        assert!(
            filter_stages(&out).is_empty(),
            "{command}: {:?}",
            out.stages
        );
        assert_eq!(out.text, normalize(ToolClass::Exec, text), "{command}");
        assert!(out.elided.is_none(), "{command}");
    }
}

#[test]
fn a_piped_chained_or_unknown_command_gets_no_filter() {
    let text = fixture("cargo_test_pass.txt");
    for command in [
        "cargo test | tail -5",
        "cargo test && cargo build",
        "cargo build; cargo test",
        "$C test",
        "make test",
        "cargo run",
        "",
    ] {
        let out = run_cmd(command, &text, &Config::default(), Some(STASH));
        assert!(
            filter_stages(&out).is_empty(),
            "{command:?}: {:?}",
            out.stages
        );
    }
    // A leading cd is not a second command.
    let out = run_cmd(
        "cd crates/common && cargo test",
        &text,
        &Config::default(),
        Some(STASH),
    );
    assert_eq!(filter_stages(&out), ["filter:cargo_test"]);
    // No command at all (the tool call had none): no filter.
    let none = Input {
        tool: "run_terminal_command",
        class: ToolClass::Exec,
        command: None,
        text: &text,
        stash_dir: Some(STASH),
    };
    assert!(filter_stages(&compact(&none, &Config::default(), &tok)).is_empty());
}

#[test]
fn filters_are_exec_only_and_obey_the_switch_and_the_stash_handle() {
    let text = fixture("cargo_test_pass.txt");
    // Exact / Search / Web / Mcp / Other classes never run one.
    for tool in [
        "read_files",
        "code_search",
        "read_url",
        "craft_call",
        "brand_new_tool",
    ] {
        let input = Input {
            tool,
            class: ToolClass::of(tool),
            command: Some("cargo test"),
            text: &text,
            stash_dir: Some(STASH),
        };
        let out = compact(&input, &Config::default(), &tok);
        assert!(filter_stages(&out).is_empty(), "{tool}");
        if ToolClass::of(tool) == ToolClass::Exact {
            assert_eq!(out.text, text, "{tool}");
        }
    }
    // `filters = false`: no filter stage, the rest of the pipeline still runs.
    let off = Config {
        filters: false,
        ..Config::default()
    };
    let out = run_cmd("cargo test", &text, &off, Some(STASH));
    assert!(filter_stages(&out).is_empty() && out.elided.is_none());
    // A lossy filter needs a stash dir (its marker names it); a lossless one does not.
    let out = run_cmd("cargo test", &text, &Config::default(), None);
    assert!(filter_stages(&out).is_empty() && out.elided.is_none());
    let status = fixture("git_status.txt");
    let out = run_cmd("git status", &status, &Config::default(), None);
    assert_eq!(filter_stages(&out), ["filter:git_status"]);
    assert!(out.elided.is_none() && !out.text.contains("[filter "));
    // A text already holding a filter marker is never filtered a second time.
    let marked = format!("{text}[filter cargo_test: 3 lines not shown; full output: s/abc.log]\n");
    assert!(
        filter_stages(&run_cmd(
            "cargo test",
            &marked,
            &Config::default(),
            Some(STASH)
        ))
        .is_empty()
    );
}

/// 300 default-format commits; subjects 150 / 151 look like error lines.
fn commit_log() -> String {
    (0..300)
        .map(|i| {
            let subject = match i {
                150 => "fix(parser): error: unexpected token no longer panics".to_owned(),
                151 => "test: FAILED cases fixed in the lexer".to_owned(),
                _ => format!("feat: add widget number {i}"),
            };
            format!(
                "commit {i:040x}\nAuthor: Dev <dev@example.test>\nDate:   Sun Nov 29 00:{:02}:36 2026 +0700\n\n    {subject}\n\n",
                i % 60
            )
        })
        .collect()
}

#[test]
fn vcs_output_is_elided_as_a_prefix_without_rescue_whatever_the_switch() {
    let raw = commit_log();
    let small = Config {
        elide_tokens: 150,
        head_lines: 10,
        tail_lines: 8,
        needle_lines: 5,
        ..Config::default()
    };
    let no_filters = Config {
        filters: false,
        ..small.clone()
    };
    // Control: the same lines from a command that is not a VCS tool get the middle rescue.
    let control = run_cmd("cat history.log", &raw, &small, Some(STASH));
    assert!(
        control.text.contains("error: unexpected token"),
        "{}",
        control.text
    );
    for (cfg, command) in [
        (&small, "git log"),
        (&no_filters, "git log"),
        (&no_filters, "cd /work/demo && git log --stat"),
        (&no_filters, "git -C x log --oneline"),
        (&no_filters, "gh pr list"),
    ] {
        let out = run_cmd(command, &raw, cfg, Some(STASH));
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines.len(), 19, "{command}: {}", out.text);
        assert!(
            lines[18].starts_with("[elided "),
            "{command}: {}",
            lines[18]
        );
        assert!(!out.text.contains("more error lines"), "{command}");
        assert!(!out.text.contains("unexpected token"), "{command}");
        assert!(!out.text.contains("FAILED cases"), "{command}");
        let e = out.elided.as_ref().expect("stashed");
        assert_eq!(e.full, raw, "{command}");
        assert!(
            out.text.contains(&format!("{STASH}/{}.log", e.hash12)),
            "{command}"
        );
        assert!(
            out.stages.iter().any(|s| s.stage == Stage::Elide),
            "{command}"
        );
    }
    // filters on: the log filter ran first (one line per commit), then the prefix cut.
    let on = run_cmd("git log", &raw, &small, Some(STASH));
    assert_eq!(filter_stages(&on), ["filter:git_log"]);
    assert!(
        on.text
            .starts_with("000000000000 2026-11-29 Dev: feat: add widget number 0\n")
    );
    // filters off: the prefix is raw git lines.
    let off = run_cmd("git log", &raw, &no_filters, Some(STASH));
    assert!(filter_stages(&off).is_empty());
    assert!(
        off.text
            .starts_with("commit 0000000000000000000000000000000000000000\nAuthor: Dev")
    );
    // The prefix cut is idempotent.
    let again = run_cmd("git log", &off.text, &no_filters, Some(STASH));
    assert_eq!(again.text, off.text);
}

fn line_cap_run(tool: &str, command: Option<&str>, text: &str) -> Output {
    let input = Input {
        tool,
        class: ToolClass::of(tool),
        command,
        text,
        stash_dir: Some(STASH),
    };
    compact(&input, &Config::default(), &tok)
}

#[test]
fn line_cap_cuts_a_5000_char_line_to_2000_plus_marker() {
    let text = format!("{}\nshort\n", "a".repeat(5000));
    for tool in ["run_terminal_command", "code_search"] {
        let out = line_cap_run(tool, None, &text);
        let first = out.text.lines().next().unwrap();
        assert_eq!(first, format!("{}… [3000 chars cut]", "a".repeat(2000)));
        assert!(out.text.ends_with("short\n"));
        assert!(out.stages.iter().any(|s| s.stage == Stage::LineCap));
        // second pass: idempotent
        assert_eq!(line_cap_run(tool, None, &out.text).text, out.text);
    }
}

#[test]
fn line_cap_leaves_1999_and_2000_char_lines() {
    for n in [1999, 2000] {
        let text = format!("{}\n", "b".repeat(n));
        let out = line_cap_run("run_terminal_command", None, &text);
        assert_eq!(out.text, text);
    }
}

#[test]
fn line_cap_cuts_thai_on_a_char_boundary() {
    let text = "ก".repeat(2500);
    let out = line_cap_run("run_terminal_command", None, &text);
    assert_eq!(out.text, format!("{}… [500 chars cut]", "ก".repeat(2000)));
}

#[test]
fn line_cap_skips_other_classes() {
    let text = "c".repeat(5000);
    assert_eq!(line_cap_run("read_url", None, &text).text, text);
}

#[test]
fn git_diff_elision_marker_names_the_paging_form() {
    let text: String = (0..400)
        .map(|i| format!("+line {i} of a long diff body\n"))
        .collect();
    let cfg = small();
    let marker_of = |cmd: &str| {
        let input = Input {
            tool: "run_terminal_command",
            class: ToolClass::Exec,
            command: Some(cmd),
            text: &text,
            stash_dir: Some(STASH),
        };
        let out = compact(&input, &cfg, &tok);
        assert!(out.elided.is_some(), "{cmd}");
        out.text
            .lines()
            .find(|l| l.starts_with("[elided "))
            .unwrap()
            .to_owned()
    };
    let hint = "page: git diff --stat, then git diff <range> -- <path>";
    assert!(marker_of("git diff").contains(hint));
    assert!(marker_of("git show HEAD").contains(hint));
    assert!(!marker_of("git log").contains("page:"));
    for cmd in [
        "cd x && git diff",
        "git status; git show HEAD",
        "git diff | head -n 500",
        "git -C x diff",
        "git --no-pager show HEAD",
        "git --no-pager diff HEAD~1 | cat",
    ] {
        assert!(marker_of(cmd).contains(hint), "{cmd}");
    }
    assert!(!marker_of("git log | head -n 500").contains("page:"));
    assert!(!marker_of("echo git diff && ls").contains("page:"));
}
