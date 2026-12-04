//! Live smoke (docs/smoke-checks.md, docs/jobs.md "Pending recovery"): `recovery_reads_a_dead_jobs_output_files`.
//! A dead job leaves `.job_<id>.stdout` / `.stderr` in its session dir (`job_io_paths`). Real files
//! in a temp dir, read back with the real `read_text_lossy` (one with bad UTF-8), then turned into
//! the result by `recovery_result` for claude, agy and an unparsed backend; empty files give the
//! one notice. No Discord, no CLI.
//! Run: `cargo test --test all smoke_job_recovery:: -- --ignored --nocapture`.

use bot::jobs::recovery::{recovery_empty, recovery_result};
use bot::session::{job_io_paths, read_text_lossy};

/// Writes the job's two output files and returns what recovery reads from them.
fn recovered(dir: &std::path::Path, job: &str, backend: &str, out: &[u8], err: &[u8]) -> String {
    let (stdout, stderr) = job_io_paths(dir, job);
    std::fs::write(&stdout, out).unwrap();
    std::fs::write(&stderr, err).unwrap();
    recovery_result(
        backend,
        &read_text_lossy(&stdout),
        &read_text_lossy(&stderr),
    )
}

#[test]
#[ignore = "live smoke: real files"]
fn recovery_reads_a_dead_jobs_output_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let started = std::time::Instant::now();

    let claude = concat!(
        r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
        "\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"all green"}"#,
        "\n"
    );
    let got = recovered(dir, "c1", "claude", claude.as_bytes(), b"warn");
    println!("claude: {got:?}");
    assert_eq!(got, "all green");

    let agy = r#"{"event":"result","result":{"response":"fixed it","conversation_id":"c1"}}"#;
    let got = recovered(dir, "g1", "agy", agy.as_bytes(), b"");
    println!("agy: {got:?}");
    assert_eq!(got, "fixed it");

    // Bad UTF-8 in the raw output is replaced, not fatal.
    let got = recovered(dir, "h1", "anvil", b"caf\xE9 done\n", b"noise");
    println!("anvil: {got:?}");
    assert_eq!(got, "caf\u{FFFD} done");

    let got = recovered(dir, "e1", "claude", b"", b"  \n");
    println!("empty: {got:?}");
    assert_eq!(got, recovery_empty());
    println!("recovery smoke in {} ms", started.elapsed().as_millis());
}
