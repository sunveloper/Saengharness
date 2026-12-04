//! The `saengharness ctx` CLI in-process (`bot::ctx::cli`); the root `tests/ctx_cli.rs` runs the
//! built exe. What can break: the env fallbacks (a blank var must count as unset), the exact
//! note/hit/repr formats a backend reads, the head/tail cut, an index failure that must still
//! print head and tail, the `run` command assembly (`--b64`, `--`, one part verbatim vs several
//! shlex-joined), exit codes, and `search`'s output cap and store errors.
//! Commands run through bash (Git Bash on Windows), so they are bash syntax.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use bot::ctx::cli::{
    self, CliEnv, FALLBACK_DB_NAME, FALLBACK_SESSION, HEAD_BYTES, SEARCH_TOTAL_CHARS,
    SPAWN_FAILED_EXIT, TAIL_BYTES, TIMEOUT_EXIT,
};
use bot::ctx::store::{SEARCH_CAP, Store};
use bot::ctx::{DB_ENV, EXE_ENV, INTENT_BYTES_DEFAULT, INTENT_BYTES_MIN, SESSION_ENV};

const EXE: &str = "C:/Saengharness/saengharness.exe";

fn env(db: PathBuf, intent_bytes: usize) -> CliEnv {
    CliEnv {
        db,
        session: "thread-1".into(),
        intent_bytes,
        exe: EXE.into(),
    }
}

fn lookup(pairs: &[(&str, &str)]) -> CliEnv {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    CliEnv::from_lookup(&|key| map.get(key).cloned())
}

/// 800 numbered lines with one unique marker in the middle: ~25 KB, far over any intent size.
fn big() -> String {
    let mut text: String = (0..400)
        .map(|i| format!("ok line {i} padding padding\n"))
        .collect();
    text.push_str("FAILED test_zebra_unique\n");
    text.extend((0..400).map(|i| format!("ok tail {i}\n")));
    text
}

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn env_reads_every_var_and_slashes_the_exe() {
    let got = lookup(&[
        (DB_ENV, "D:/data/ctx.db"),
        (SESSION_ENV, "thread-9"),
        ("SAENGHARNESS_CTX_INTENT_BYTES", " 7000 "),
        (EXE_ENV, r"C:\Program Files\Saengharness\saengharness.exe"),
    ]);
    assert_eq!(got.db, PathBuf::from("D:/data/ctx.db"));
    assert_eq!(got.session, "thread-9");
    assert_eq!(got.intent_bytes, 7000);
    assert_eq!(got.exe, "C:/Program Files/Saengharness/saengharness.exe");
}

#[test]
fn blank_or_bad_env_falls_back() {
    let got = lookup(&[
        (DB_ENV, "  "),
        (SESSION_ENV, ""),
        ("SAENGHARNESS_CTX_INTENT_BYTES", "lots"),
        (EXE_ENV, " "),
    ]);
    assert_eq!(got.db, std::env::temp_dir().join(FALLBACK_DB_NAME));
    assert_eq!(got.session, FALLBACK_SESSION);
    assert_eq!(got.intent_bytes as i64, INTENT_BYTES_DEFAULT);
    // No SAENGHARNESS_CTX_EXE: this test binary, slashed.
    assert!(!got.exe.contains('\\'), "{}", got.exe);
    assert!(got.exe.contains("all"), "{}", got.exe);
    // Below the floor is raised to it; there is no ceiling.
    assert_eq!(
        lookup(&[("SAENGHARNESS_CTX_INTENT_BYTES", "10")]).intent_bytes as i64,
        INTENT_BYTES_MIN
    );
    assert_eq!(
        lookup(&[("SAENGHARNESS_CTX_INTENT_BYTES", "900000")]).intent_bytes,
        900_000
    );
}

#[test]
fn the_process_env_and_the_hook_name_the_same_exe() {
    // `hook ctx` rewrites to `self_exe()`; the "More:" note names `CliEnv.exe`: one exe.
    let got = CliEnv::from_process();
    assert_eq!(got.exe, cli::self_exe());
    assert!(!got.exe.contains('\\'), "{}", got.exe);
    assert!(got.intent_bytes as i64 >= INTENT_BYTES_MIN);
}

#[test]
fn finish_adds_one_newline_only_when_missing() {
    assert_eq!(cli::finish(""), "");
    assert_eq!(cli::finish("a"), "a\n");
    assert_eq!(cli::finish("a\n"), "a\n");
}

#[test]
fn py_repr_quotes_and_escapes_like_a_literal() {
    assert_eq!(cli::quote_repr("qqqq"), "'qqqq'");
    assert_eq!(cli::quote_repr("it's"), "\"it's\"");
    assert_eq!(cli::quote_repr("it's \"x\""), "'it\\'s \"x\"'");
    assert_eq!(cli::quote_repr("a\\b\n\r\t"), "'a\\\\b\\n\\r\\t'");
    assert_eq!(cli::quote_repr("\u{1}\u{7f}é"), "'\\x01\\x7fé'");
}

#[test]
fn small_output_is_returned_raw_and_not_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("ctx.db");
    let out = cli::sandbox(&env(db.clone(), 2000), "run: echo", "small\n", Some("x"));
    assert_eq!(out, "small\n");
    assert!(!db.exists());
}

#[test]
fn big_output_with_a_matching_intent_returns_the_note_and_hits_only() {
    let dir = tempfile::tempdir().unwrap();
    let text = big();
    let out = cli::sandbox(
        &env(dir.path().join("ctx.db"), 2000),
        "run: tests",
        &text,
        Some("zebra failure"),
    );
    let lines = text.matches('\n').count();
    assert!(
        out.starts_with(&format!(
            "[ctx] {} bytes ({lines} lines) indexed as source #1. More: \"{EXE}\" ctx search \"query\" --source 1\n[ctx] terms: ",
            text.len()
        )),
        "{out}"
    );
    assert!(out.contains("--- #1 run: tests :: "), "{out}");
    assert!(out.contains("test_zebra_unique"));
    assert!(!out.contains("ok line 0 "));
    assert!(out.ends_with('\n'));
}

#[test]
fn big_output_without_a_hit_returns_head_note_and_tail() {
    let dir = tempfile::tempdir().unwrap();
    let text = big();
    let out = cli::sandbox(
        &env(dir.path().join("ctx.db"), 2000),
        "run: tests",
        &text,
        Some("qqqq"),
    );
    assert!(out.starts_with(&text[..HEAD_BYTES]), "{out}");
    assert!(out.ends_with(&text[text.len() - TAIL_BYTES..]));
    assert!(out.contains("indexed as source #1"));
    assert!(out.contains("[ctx] no section matched intent 'qqqq'; head and tail follow\n…\n"));
    // No intent: no "no section" line.
    let out = cli::sandbox(
        &env(dir.path().join("ctx.db"), 2000),
        "run: again",
        &text,
        None,
    );
    assert!(out.contains("indexed as source #2"), "{out}");
    assert!(!out.contains("no section matched"));
}

#[test]
fn head_and_tail_cut_on_char_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    // 3-byte chars: byte 1000 falls inside one.
    let text = "€".repeat(2000);
    let out = cli::sandbox(&env(dir.path().join("ctx.db"), 600), "run: x", &text, None);
    // Both cuts drop the split char rather than slice inside it.
    let head = out.split('\n').next().unwrap();
    assert_eq!(head, "€".repeat(HEAD_BYTES / 3));
    let tail = out.rsplit('\n').next().unwrap();
    assert_eq!(tail, "€".repeat(TAIL_BYTES / 3));
}

#[test]
fn an_index_failure_still_returns_head_and_tail() {
    let dir = tempfile::tempdir().unwrap();
    // The db path is a directory: the store cannot open it.
    let text = big();
    let out = cli::sandbox(
        &env(dir.path().to_path_buf(), 2000),
        "run: x",
        &text,
        Some("zebra"),
    );
    assert!(out.starts_with(&text[..HEAD_BYTES]), "{out}");
    assert!(
        out.contains(&format!("\n…\n[ctx] {} bytes not indexed: ", text.len())),
        "{out}"
    );
    assert!(out.ends_with(&text[text.len() - TAIL_BYTES..]));
}

#[test]
fn run_passes_the_exit_code_and_merges_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let e = env(dir.path().join("ctx.db"), 2000);
    let (code, out) = cli::run(
        &e,
        None,
        60.0,
        None,
        &args(&["--", "echo out; echo err >&2; exit 3"]),
    );
    assert_eq!(code, 3);
    assert!(out.contains("out") && out.contains("err"), "{out}");
}

#[test]
fn run_shlex_joins_several_parts_and_keeps_one_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let e = env(dir.path().join("ctx.db"), 2000);
    // Several parts: each one word, so `a b` stays one argument.
    let (code, out) = cli::run(&e, None, 60.0, None, &args(&["printf", "[%s]", "a b", "c"]));
    assert_eq!((code, out.as_str()), (0, "[a b][c]"));
    // One part: a whole bash line, not quoted.
    let (code, out) = cli::run(&e, None, 60.0, None, &args(&["printf '[%s]' x y"]));
    assert_eq!((code, out.as_str()), (0, "[x][y]"));
}

#[test]
fn run_decodes_b64_and_rejects_bad_input() {
    let dir = tempfile::tempdir().unwrap();
    let e = env(dir.path().join("ctx.db"), 2000);
    let b64 = URL_SAFE.encode("echo decoded");
    let (code, out) = cli::run(&e, None, 60.0, Some(&format!(" {b64}\n")), &[]);
    assert_eq!((code, out.trim()), (0, "decoded"));
    let (code, out) = cli::run(&e, None, 60.0, Some("!!not b64!!"), &[]);
    assert_eq!(code, 2);
    assert!(out.starts_with("[ctx] run: bad --b64: "), "{out}");
    let (code, out) = cli::run(&e, None, 60.0, Some(&URL_SAFE.encode([0xff, 0xfe])), &[]);
    assert_eq!(code, 2);
    assert!(out.starts_with("[ctx] run: bad --b64: "), "{out}");
}

#[test]
fn run_without_a_command_exits_2() {
    let e = env(PathBuf::from("unused.db"), 2000);
    let want = (2, "[ctx] run: no command given".to_string());
    assert_eq!(cli::run(&e, None, 60.0, None, &args(&["--", "  "])), want);
    assert_eq!(cli::run(&e, None, 60.0, None, &args(&["--"])), want);
    assert_eq!(cli::run(&e, None, 60.0, Some(""), &[]), want);
}

#[test]
fn run_reports_a_command_that_cannot_be_spawned() {
    let e = env(PathBuf::from("unused.db"), 2000);
    // A NUL byte: shlex refuses it (plain join fallback) and no OS takes it as an argument.
    let (code, out) = cli::run(&e, None, 60.0, None, &args(&["echo", "a\0b"]));
    assert_eq!(code, SPAWN_FAILED_EXIT);
    assert!(out.starts_with("[ctx] run: "), "{out}");
}

#[test]
fn run_big_output_goes_through_the_sandbox_with_the_command_as_label() {
    let dir = tempfile::tempdir().unwrap();
    let e = env(dir.path().join("ctx.db"), 2000);
    let command = "for i in $(seq 0 399); do echo \"ok line $i padding\"; done; echo FAILED test_zebra_unique";
    let (code, out) = cli::run(&e, Some("zebra"), 60.0, None, &args(&[command]));
    assert_eq!(code, 0);
    let label: String = command.chars().take(120).collect();
    assert!(out.contains(&format!("--- #1 run: {label} :: ")), "{out}");
    assert!(out.contains("test_zebra_unique"));
}

#[test]
fn run_kills_on_timeout_and_returns_124() {
    let dir = tempfile::tempdir().unwrap();
    let e = env(dir.path().join("ctx.db"), 2000);
    let start = std::time::Instant::now();
    let (code, out) = cli::run(&e, None, 1.0, None, &args(&["echo started; sleep 30"]));
    assert_eq!(code, TIMEOUT_EXIT);
    assert!(out.contains("started"), "{out}");
    assert!(
        out.ends_with("\n[ctx] command timed out after 1s; process tree killed\n"),
        "{out}"
    );
    assert!(start.elapsed().as_secs() < 20);
}

#[test]
fn file_is_sandboxed_under_its_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("build.log");
    std::fs::write(&path, big()).unwrap();
    let (code, out) = cli::file(&env(dir.path().join("ctx.db"), 2000), &path, "zebra");
    assert_eq!(code, 0);
    let abs = std::path::absolute(&path).unwrap();
    assert!(
        out.contains(&format!("--- #1 file: {} :: ", abs.display())),
        "{out}"
    );
    assert!(out.contains("test_zebra_unique"));
    // Small and not UTF-8: raw, lossy.
    std::fs::write(&path, b"ok \xff done").unwrap();
    let (code, out) = cli::file(&env(dir.path().join("ctx.db"), 2000), &path, "x");
    assert_eq!((code, out.as_str()), (0, "ok \u{fffd} done"));
}

#[test]
fn an_unreadable_file_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.log");
    let (code, out) = cli::file(&env(dir.path().join("ctx.db"), 2000), &path, "x");
    assert_eq!(code, 1);
    assert!(
        out.starts_with(&format!("[ctx] file: {}: ", path.display())),
        "{out}"
    );
}

fn indexed(dir: &Path) -> CliEnv {
    let e = env(dir.join("ctx.db"), 2000);
    let mut store = Store::open(&e.db, &e.session).unwrap();
    store.index("run: tests", &big()).unwrap();
    e
}

#[test]
fn search_returns_a_block_per_query() {
    let dir = tempfile::tempdir().unwrap();
    let e = indexed(dir.path());
    let (code, out) = cli::search(&e, &args(&["zebra", "qqqq"]), Some(1));
    assert_eq!(code, 0);
    let (zebra, none) = out.split_once("\n\n## qqqq\n").unwrap();
    assert!(
        zebra.starts_with("## zebra\n--- #1 run: tests :: "),
        "{out}"
    );
    assert!(zebra.contains("test_zebra_unique"));
    assert_eq!(none, "(no match)");
    // Another source only: nothing.
    let (_, out) = cli::search(&e, &args(&["zebra"]), Some(99));
    assert_eq!(out, "## zebra\n(no match)");
}

#[test]
fn search_stops_at_the_output_cap() {
    let dir = tempfile::tempdir().unwrap();
    let e = indexed(dir.path());
    let long = "q".repeat(SEARCH_TOTAL_CHARS / 2);
    let (code, out) = cli::search(&e, &[long.clone(), long.clone(), long], None);
    assert_eq!(code, 0);
    let blocks: Vec<&str> = out.split("\n\n").collect();
    assert_eq!(blocks.len(), 2, "{}", out.len());
    assert_eq!(
        blocks[1],
        format!("[ctx] output cap {SEARCH_TOTAL_CHARS} chars reached; remaining queries skipped")
    );
}

#[test]
fn search_is_throttled_per_session() {
    let dir = tempfile::tempdir().unwrap();
    let e = indexed(dir.path());
    for _ in 0..SEARCH_CAP {
        assert_eq!(cli::search(&e, &args(&["zebra"]), None).0, 0);
    }
    let (code, out) = cli::search(&e, &args(&["zebra"]), None);
    assert_eq!(code, 2);
    assert!(
        out.starts_with(&format!(
            "[ctx] search throttled: over {SEARCH_CAP} calls in "
        )),
        "{out}"
    );
    // Another session keeps its own budget.
    let other = CliEnv {
        session: "thread-2".into(),
        ..e
    };
    assert_eq!(cli::search(&other, &args(&["zebra"]), None).0, 0);
}

#[test]
fn a_store_error_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = cli::search(&env(dir.path().to_path_buf(), 2000), &args(&["x"]), None);
    assert_eq!(code, 1);
    assert!(out.starts_with("[ctx] search: "), "{out}");
}
