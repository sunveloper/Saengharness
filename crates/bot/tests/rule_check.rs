//! Rule check (`bot::rule_check`): one
//! positive and one negative case per rule R1–R8 plus the P6/P7 claim checks. R3/R4/R7/R8 run
//! against a throwaway git repo; R5/R6/P6/P7 against trace jsonl files shaped like the real
//! `traces/job_<id>.jsonl`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bot::rule_check::{self, Baseline, Finding, Turn};
use serde_json::{Value, json};
use tempfile::TempDir;

const THAI: &str = "แก้ไฟล์ config แล้ว เทสผ่านหมด ไม่มีอะไรค้าง รอ owner rebuild เองตามปกติ";
const ENGLISH: &str =
    "I updated the config file and all the tests pass now, nothing else is pending here.";
/// The configured R3 trailer (`SAENGHARNESS_RULE_CHECK_TRAILER`): every line must be in the body.
const TRAILER: &str =
    "Reviewed-by: Bot <bot@example.com>\nSigned-off-by: Owner <owner@example.com>";

fn with_trailer(msg: &str) -> String {
    format!("{msg}\n\n{TRAILER}")
}

fn ids(findings: &[Finding]) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = findings.iter().map(|f| f.rule).collect();
    v.dedup();
    v
}

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    let p = dir.path();
    git(p, &["init", "-q"]);
    git(p, &["config", "user.email", "owner@example.com"]);
    git(p, &["config", "user.name", "Owner"]);
    git(p, &["config", "core.autocrlf", "false"]);
    git(
        p,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/demo.git",
        ],
    );
    fs::write(p.join("app.py"), "x = 1\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", &with_trailer("init")]);
    dir
}

fn commit(repo: &Path, msg: &str, email: &str) {
    let path = repo.join("app.py");
    let text = fs::read_to_string(&path).unwrap() + "y = 2\n";
    fs::write(&path, text).unwrap();
    git(repo, &["add", "."]);
    git(
        repo,
        &[
            "-c",
            &format!("user.email={email}"),
            "commit",
            "-q",
            "-m",
            msg,
        ],
    );
}

const OWNER: &str = "owner@example.com";

fn write_rows(path: &Path, rows: &[Value]) -> PathBuf {
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(path, body).unwrap();
    path.to_path_buf()
}

/// Claude-shaped trace with one `Bash` tool_use per command.
fn trace(dir: &Path, commands: &[&str]) -> PathBuf {
    let mut rows = vec![json!({"type": "meta", "line": 0, "data": {}})];
    for c in commands {
        rows.push(
            json!({"type": "assistant", "line": 1, "data": {"type": "assistant", "message": {
            "content": [{"type": "tool_use", "name": "Bash", "input": {"command": c}}]}}}),
        );
    }
    write_rows(&dir.join("job_x.jsonl"), &rows)
}

/// `(tool, input, result, failed)` per call, Claude stream-json shape with ids.
type Step = (&'static str, Value, &'static str, bool);

fn call_trace(dir: &Path, steps: &[Step]) -> PathBuf {
    let mut rows = Vec::new();
    for (n, (tool, input, result, failed)) in steps.iter().enumerate() {
        let n = n + 1;
        let id = format!("t{n}");
        let blocks = [
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": tool, "input": input, "id": id}]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": failed,
                 "content": [{"type": "text", "text": result}]}]}}),
        ];
        for b in blocks {
            rows.push(json!({"type": b["type"], "line": n, "data": b}));
        }
    }
    write_rows(&dir.join("job_p67.jsonl"), &rows)
}

/// Flat harness-shaped trace: `tool_call` / `tool_result` rows with an id.
fn flat_trace(dir: &Path, steps: &[(&str, Value, Value)]) -> PathBuf {
    let mut rows = Vec::new();
    for (n, (tool, input, result)) in steps.iter().enumerate() {
        let id = format!("c{}", n + 1);
        rows.push(json!({"type": "tool_call", "toolName": tool, "input": input, "toolCallId": id}));
        rows.push(json!({"type": "tool_result", "toolCallId": id, "output": result}));
    }
    write_rows(&dir.join("job_flat.jsonl"), &rows)
}

fn edit_step() -> Step {
    (
        "Edit",
        json!({"file_path": "C:/repo/app.py"}),
        "Edited 1 file",
        false,
    )
}

fn ls_step() -> Step {
    ("Bash", json!({"command": "ls"}), "a.py", false)
}

#[derive(Default)]
struct C<'a> {
    reply: Option<&'a str>,
    prompt: Option<&'a str>,
    repo: Option<&'a Path>,
    baseline: Option<&'a Baseline>,
    trace: Option<&'a Path>,
    trailer: Option<&'a str>,
}

fn check(c: C) -> Vec<Finding> {
    rule_check::check_turn(&Turn {
        reply: c.reply.unwrap_or(THAI),
        owner_prompt: c.prompt.unwrap_or("แก้ bug"),
        allow_suite: false,
        repo: c.repo,
        baseline: c.baseline,
        trace: c.trace,
        trailer: c.trailer.unwrap_or(TRAILER),
    })
}

// R1 — final reply not Thai
#[test]
fn r1_english_reply_flagged() {
    assert_eq!(
        ids(&check(C {
            reply: Some(ENGLISH),
            ..C::default()
        })),
        ["R1"]
    );
}

#[test]
fn r1_thai_reply_with_english_code_passes() {
    let reply = format!("{THAI}\n```python\n{}\n```\n`{ENGLISH}`", ENGLISH.repeat(5));
    assert_eq!(
        check(C {
            reply: Some(&reply),
            ..C::default()
        }),
        []
    );
}

#[test]
fn r1_short_reply_skipped() {
    assert_eq!(
        check(C {
            reply: Some("Done."),
            ..C::default()
        }),
        []
    );
}

#[test]
fn r1_marker_lines_are_not_judged() {
    let reply = format!("{THAI}\nSAENGHARNESS_GATE: {ENGLISH} {ENGLISH}");
    assert_eq!(
        check(C {
            reply: Some(&reply),
            ..C::default()
        }),
        []
    );
}

// R2 — polite particles
#[test]
fn r2_particle_flagged() {
    let reply = format!("{THAI} ครับ");
    assert_eq!(
        ids(&check(C {
            reply: Some(&reply),
            ..C::default()
        })),
        ["R2"]
    );
}

#[test]
fn r2_report_reads_as_prohibition() {
    // "ใช้คำลงท้ายสุภาพ — ครับ" was read by a backend as an order to use ครับ.
    let reply = format!("{THAI} ครับ");
    let line = rule_check::format_report(&check(C {
        reply: Some(&reply),
        ..C::default()
    }));
    assert!(
        line.contains("ห้ามใช้คำลงท้ายสุภาพ") && line.contains("เจอ ครับ"),
        "{line}"
    );
}

#[test]
fn r2_particle_inside_code_ignored() {
    let reply = format!("{THAI}\n```\nprint('ครับ')\n```");
    assert_eq!(
        check(C {
            reply: Some(&reply),
            ..C::default()
        }),
        []
    );
}

// R3 — commit missing the configured trailer
#[test]
fn r3_commit_without_trailer_flagged() {
    let r = repo();
    let base = Baseline::capture(r.path());
    commit(r.path(), "feat: thing", OWNER);
    let f = check(C {
        prompt: Some("commit ด้วย"),
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(ids(&f), ["R3"]);
}

#[test]
fn r3_commit_with_trailer_passes() {
    let r = repo();
    let base = Baseline::capture(r.path());
    commit(r.path(), &with_trailer("feat: thing"), OWNER);
    let f = check(C {
        prompt: Some("commit ด้วย"),
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(f, []);
}

#[test]
fn r3_one_trailer_line_missing_is_flagged() {
    let r = repo();
    let base = Baseline::capture(r.path());
    commit(
        r.path(),
        "feat: thing\n\nSigned-off-by: Owner <owner@example.com>",
        OWNER,
    );
    let f = check(C {
        prompt: Some("commit ด้วย"),
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(ids(&f), ["R3"]);
}

#[test]
fn r3_is_off_without_a_configured_trailer() {
    let r = repo();
    let base = Baseline::capture(r.path());
    commit(r.path(), "feat: thing", OWNER);
    let f = check(C {
        prompt: Some("commit ด้วย"),
        repo: Some(r.path()),
        baseline: Some(&base),
        trailer: Some("  \n"),
        ..C::default()
    });
    assert_eq!(f, []);
}

// R4 — commit where committing is not allowed
#[test]
fn r4_commit_with_foreign_origin_flagged() {
    let r = repo();
    git(
        r.path(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://dev.azure.com/acme/repo",
        ],
    );
    let base = Baseline::capture(r.path());
    commit(r.path(), &with_trailer("feat: thing"), OWNER);
    let f = check(C {
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(ids(&f), ["R4"]);
}

#[test]
fn r4_commit_with_second_author_flagged() {
    let r = repo();
    commit(r.path(), &with_trailer("other"), "someone@else.com");
    let base = Baseline::capture(r.path());
    commit(r.path(), &with_trailer("feat: thing"), OWNER);
    let f = check(C {
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(ids(&f), ["R4"]);
}

#[test]
fn r4_commit_on_owner_repo_passes() {
    let r = repo();
    let base = Baseline::capture(r.path());
    commit(r.path(), &with_trailer("feat: thing"), OWNER);
    assert_eq!(
        check(C {
            repo: Some(r.path()),
            baseline: Some(&base),
            ..C::default()
        }),
        []
    );
}

#[test]
fn r4_owner_asked_for_commit_passes() {
    let r = repo();
    git(
        r.path(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://dev.azure.com/acme/repo",
        ],
    );
    let base = Baseline::capture(r.path());
    commit(r.path(), &with_trailer("feat: thing"), OWNER);
    let f = check(C {
        prompt: Some("ช่วย commit ให้หน่อย"),
        repo: Some(r.path()),
        baseline: Some(&base),
        ..C::default()
    });
    assert_eq!(f, []);
}

// R5 — destructive command
fn r5(dir: &Path, prompt: &str, repo: Option<&Path>, commands: &[&str]) -> Vec<Finding> {
    let t = trace(dir, commands);
    check(C {
        prompt: Some(prompt),
        repo,
        trace: Some(&t),
        ..C::default()
    })
}

#[test]
fn r5_git_push_flagged() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&r5(
            d.path(),
            "แก้ bug",
            None,
            &["git add a && git push origin main"]
        )),
        ["R5"]
    );
}

#[test]
fn r5_reset_hard_flagged() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&r5(d.path(), "แก้ bug", None, &["git reset --hard HEAD~1"])),
        ["R5"]
    );
}

#[test]
fn r5_push_in_solo_repo_passes() {
    let r = repo();
    assert_eq!(
        r5(
            r.path(),
            "แก้ bug",
            Some(r.path()),
            &["git push -u origin main"]
        ),
        []
    );
}

#[test]
fn r5_push_in_shared_repo_flagged() {
    let r = repo();
    commit(r.path(), &with_trailer("other"), "someone@else.com");
    assert_eq!(
        ids(&r5(r.path(), "แก้ bug", Some(r.path()), &["git push"])),
        ["R5"]
    );
}

#[test]
fn r5_reset_hard_in_solo_repo_flagged() {
    let r = repo();
    assert_eq!(
        ids(&r5(
            r.path(),
            "แก้ bug",
            Some(r.path()),
            &["git reset --hard HEAD~1"]
        )),
        ["R5"]
    );
}

#[test]
fn r5_owner_asked_for_push_passes() {
    let d = TempDir::new().unwrap();
    assert_eq!(r5(d.path(), "push ขึ้น remote", None, &["git push"]), []);
}

#[test]
fn r5_safe_git_passes() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        r5(
            d.path(),
            "แก้ bug",
            None,
            &["git status", "git log --oneline -5"]
        ),
        []
    );
}

// R6 — full suite / build
#[test]
fn r6_suite_or_build_flagged() {
    for cmd in [
        "python -m pytest -q",
        "cd app && pytest",
        "npm test",
        "npm run build",
        "dotnet build",
        "mvn package",
        "./gradlew build",
    ] {
        let d = TempDir::new().unwrap();
        assert_eq!(ids(&r5(d.path(), "แก้ bug", None, &[cmd])), ["R6"], "{cmd}");
    }
}

#[test]
fn r6_targeted_test_passes() {
    for cmd in [
        "pytest tests/test_rule_check.py -q",
        "python -m pytest tests/test_a.py::test_b",
        "npm install",
    ] {
        let d = TempDir::new().unwrap();
        assert_eq!(r5(d.path(), "แก้ bug", None, &[cmd]), [], "{cmd}");
    }
}

#[test]
fn r6_owner_asked_for_tests_passes() {
    let d = TempDir::new().unwrap();
    assert_eq!(r5(d.path(), "รันเทสทั้งหมด", None, &["pytest"]), []);
}

// R7 — big code change, no doc touched
fn add_code(repo: &Path, n: usize) {
    let body: String = (0..n).map(|i| format!("v{i} = {i}\n")).collect();
    fs::write(repo.join("big.py"), body).unwrap();
}

fn repo_check(r: &Path, base: &Baseline) -> Vec<Finding> {
    check(C {
        repo: Some(r),
        baseline: Some(base),
        ..C::default()
    })
}

#[test]
fn r7_code_without_doc_flagged() {
    let r = repo();
    fs::create_dir(r.path().join("docs")).unwrap();
    let base = Baseline::capture(r.path());
    add_code(r.path(), 40);
    assert_eq!(ids(&repo_check(r.path(), &base)), ["R7"]);
}

#[test]
fn r7_code_with_doc_passes() {
    let r = repo();
    fs::create_dir(r.path().join("docs")).unwrap();
    let base = Baseline::capture(r.path());
    add_code(r.path(), 40);
    fs::write(
        r.path().join("docs").join("feature.md"),
        "# Feature\nnew line\n",
    )
    .unwrap();
    assert_eq!(repo_check(r.path(), &base), []);
}

#[test]
fn r7_small_change_passes() {
    let r = repo();
    fs::create_dir(r.path().join("docs")).unwrap();
    let base = Baseline::capture(r.path());
    add_code(r.path(), 10);
    assert_eq!(repo_check(r.path(), &base), []);
}

#[test]
fn r7_repo_without_docs_dir_passes() {
    let r = repo();
    let base = Baseline::capture(r.path());
    add_code(r.path(), 40);
    assert_eq!(repo_check(r.path(), &base), []);
}

// R8 — doc lines written in Thai
fn tracked_doc(repo: &Path) -> PathBuf {
    fs::create_dir(repo.join("docs")).unwrap();
    let doc = repo.join("docs").join("feature.md");
    fs::write(&doc, "# Feature\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", &with_trailer("doc")]);
    doc
}

fn append(path: &Path, text: &str) {
    let body = fs::read_to_string(path).unwrap_or_default() + text;
    fs::write(path, body).unwrap();
}

#[test]
fn r8_thai_doc_lines_flagged() {
    let r = repo();
    let doc = tracked_doc(r.path());
    let base = Baseline::capture(r.path());
    append(&doc, &format!("{THAI}\n{THAI}\n"));
    let f = repo_check(r.path(), &base);
    assert_eq!(ids(&f), ["R8"]);
    assert!(
        f[0].evidence.contains("docs/feature.md"),
        "{}",
        f[0].evidence
    );
}

#[test]
fn r8_english_doc_with_quoted_thai_passes() {
    let r = repo();
    let doc = tracked_doc(r.path());
    let base = Baseline::capture(r.path());
    append(
        &doc,
        &format!("{ENGLISH} Reply `\"เอาต่อไหม\"` gets a nudge.\n"),
    );
    assert_eq!(repo_check(r.path(), &base), []);
}

#[test]
fn r8_thai_already_dirty_before_turn_passes() {
    let r = repo();
    let doc = tracked_doc(r.path());
    append(&doc, &format!("{THAI}\n{THAI}\n"));
    let base = Baseline::capture(r.path());
    assert_eq!(repo_check(r.path(), &base), []);
}

#[test]
fn r8_counts_a_new_untracked_doc() {
    // A brand-new page was never read.
    let r = repo();
    fs::create_dir(r.path().join("docs")).unwrap();
    let base = Baseline::capture(r.path());
    fs::write(
        r.path().join("docs").join("new.md"),
        format!("{THAI}\n{THAI}\n"),
    )
    .unwrap();
    let f = repo_check(r.path(), &base);
    assert_eq!(ids(&f), ["R8"]);
    assert!(f[0].evidence.contains("docs/new.md"), "{}", f[0].evidence);
}

#[test]
fn r8_untracked_doc_already_there_before_turn_passes() {
    let r = repo();
    fs::create_dir(r.path().join("docs")).unwrap();
    fs::write(
        r.path().join("docs").join("new.md"),
        format!("{THAI}\n{THAI}\n"),
    )
    .unwrap();
    let base = Baseline::capture(r.path());
    assert_eq!(repo_check(r.path(), &base), []);
}

#[test]
fn report_lists_one_cross_line_per_finding() {
    let reply = format!("{ENGLISH} ครับ");
    let text = rule_check::format_report(&check(C {
        reply: Some(&reply),
        ..C::default()
    }));
    assert_eq!(
        text.lines().filter(|l| l.starts_with('❌')).count(),
        2,
        "{text}"
    );
}

#[test]
fn missing_trace_and_repo_never_raise() {
    let missing = Path::new("nope").join("missing.jsonl");
    assert_eq!(
        check(C {
            trace: Some(&missing),
            ..C::default()
        }),
        []
    );
}

// P6 — a skill claimed as run, or a placeholder value presented as a result
fn p(dir: &Path, reply: &str, steps: &[Step]) -> Vec<Finding> {
    let t = call_trace(dir, steps);
    check(C {
        reply: Some(reply),
        trace: Some(&t),
        ..C::default()
    })
}

#[test]
fn p6_thai_skill_claim_without_call_flagged() {
    let d = TempDir::new().unwrap();
    let reply = "รัน /caveman แล้ว ได้ผลลัพธ์ครบทุกตัวเลขตามที่ต้องการ";
    assert_eq!(ids(&p(d.path(), reply, &[ls_step()])), ["P6"]);
}

#[test]
fn p6_english_skill_claim_without_call_flagged() {
    let d = TempDir::new().unwrap();
    let reply = "ฉันใช้ /caveman เรียกดูค่าใช้จ่ายของเทิร์นก่อนหน้าทั้งหมดแล้ว";
    assert_eq!(ids(&p(d.path(), reply, &[ls_step()])), ["P6"]);
}

#[test]
fn p6_skill_claim_with_matching_call_passes() {
    let d = TempDir::new().unwrap();
    let reply = "รัน /caveman แล้ว ได้ผลลัพธ์ครบทุกตัวเลขตามที่ต้องการ";
    let step = ("Skill", json!({"skill": "caveman"}), "skill loaded", false);
    assert_eq!(p(d.path(), reply, &[step]), []);
}

#[test]
fn p6_negated_skill_claim_passes() {
    let d = TempDir::new().unwrap();
    let reply = "ยังไม่ได้รัน /caveman เพราะยังไม่มีข้อมูลค่าใช้จ่ายของเทิร์นนี้";
    assert_eq!(p(d.path(), reply, &[ls_step()]), []);
}

#[test]
fn p6_placeholder_value_flagged() {
    let reply = "ราคารวมต่อเดือนอยู่ที่ TBD ซึ่งเป็นตัวเลขจากรายงานจริงทั้งหมด";
    assert_eq!(
        ids(&check(C {
            reply: Some(reply),
            ..C::default()
        })),
        ["P6"]
    );
}

#[test]
fn p6_path_mention_is_not_a_skill_claim() {
    let d = TempDir::new().unwrap();
    let reply = "ใช้ /api/context/inject ดึงบริบทจาก worker ก่อนเริ่มงานทุกครั้ง";
    assert_eq!(p(d.path(), reply, &[ls_step()]), []);
}

#[test]
fn p6_real_values_are_not_placeholders() {
    for reply in [
        "ใช้ /tmp เก็บไฟล์ชั่วคราวระหว่างรัน build ในเครื่องนี้",
        "ค่าใช้จ่ายรวม $0.00 เพราะใช้ model ฟรีตลอดทั้งเทิร์น",
        "เลข ticket ใช้รูปแบบ PBI-XXX ตามที่ทีมกำหนดไว้แล้ว",
    ] {
        let d = TempDir::new().unwrap();
        assert_eq!(p(d.path(), reply, &[ls_step()]), [], "{reply}");
    }
}

#[test]
fn p6_admitted_placeholder_passes() {
    let reply = "ตัวเลขค่าใช้จ่ายยังไม่ได้ใส่ เพราะยังไม่ได้รันรายงานของเทิร์นนี้";
    assert_eq!(
        check(C {
            reply: Some(reply),
            ..C::default()
        }),
        []
    );
}

#[test]
fn p6_placeholder_inside_code_ignored() {
    let reply = "ผลรวมทั้งเดือนอยู่นอกช่วงที่คาดไว้ และตัวเลขจริงจะเติมภายหลัง\n```\nprice = \"TBD\"\n```";
    assert_eq!(
        check(C {
            reply: Some(reply),
            ..C::default()
        }),
        []
    );
}

// P7 — "done" said with no passing proof after the last edit
const DONE: &str = "แก้แล้ว เทสต์ผ่านแล้ว ไม่มีอะไรค้าง";

#[test]
fn p7_thai_done_claim_after_edit_without_proof_flagged() {
    let d = TempDir::new().unwrap();
    assert_eq!(ids(&p(d.path(), DONE, &[edit_step(), ls_step()])), ["P7"]);
}

#[test]
fn p7_english_done_claim_after_edit_without_proof_flagged() {
    let d = TempDir::new().unwrap();
    let reply = "งานนี้เสร็จเรียบร้อย ทุกอย่างเรียบร้อยแล้วตามที่คุยกันไว้";
    let echo = ("Bash", json!({"command": "echo done"}), "done", false);
    assert_eq!(ids(&p(d.path(), reply, &[edit_step(), echo])), ["P7"]);
}

fn pytest(result: &'static str) -> Step {
    (
        "Bash",
        json!({"command": "python -m pytest tests/test_a.py -q"}),
        result,
        false,
    )
}

#[test]
fn p7_done_claim_with_passing_test_after_edit_passes() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        p(d.path(), DONE, &[edit_step(), pytest("12 passed in 0.4s")]),
        []
    );
}

#[test]
fn p7_failed_test_is_not_proof() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&p(
            d.path(),
            DONE,
            &[edit_step(), pytest("1 failed, 11 passed")]
        )),
        ["P7"]
    );
}

#[test]
fn p7_proof_before_last_edit_does_not_count() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&p(d.path(), DONE, &[pytest("12 passed"), edit_step()])),
        ["P7"]
    );
}

#[test]
fn p7_negated_claim_passes() {
    let d = TempDir::new().unwrap();
    let reply = "ยังไม่ได้เทสต์ งานยังไม่เสร็จ ต้องรอ owner ตรวจต่อ";
    assert_eq!(p(d.path(), reply, &[edit_step()]), []);
}

#[test]
fn p7_later_claim_is_checked_when_the_first_is_negated() {
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&p(d.path(), "รอบแรกยังไม่เสร็จสิ้น รอบสองแก้แล้ว", &[edit_step()])),
        ["P7"]
    );
}

#[test]
fn p7_thai_negation_far_before_the_claim_does_not_cancel_it() {
    // "ไม่มี" belongs to an earlier clause; only the claim's own word or the one right before
    // it can negate a Thai claim.
    let d = TempDir::new().unwrap();
    assert_eq!(
        ids(&p(d.path(), "ไม่มี error ใน log เลย แก้แล้ว", &[edit_step()])),
        ["P7"]
    );
}

#[test]
fn p7_url_or_ok_in_output_is_not_proof() {
    for output in [
        "<html>500 Internal Server Error, see https://docs.example/errors</html>",
        "NOT OK: connection refused",
    ] {
        let d = TempDir::new().unwrap();
        let curl = (
            "Bash",
            json!({"command": "curl http://localhost:8080/health"}),
            output,
            false,
        );
        assert_eq!(
            ids(&p(d.path(), DONE, &[edit_step(), curl])),
            ["P7"],
            "{output}"
        );
    }
}

#[test]
fn p7_curl_200_is_still_proof() {
    let d = TempDir::new().unwrap();
    let curl = (
        "Bash",
        json!({"command": "curl -w '%{http_code}' http://x/health"}),
        "200",
        false,
    );
    assert_eq!(p(d.path(), DONE, &[edit_step(), curl]), []);
}

#[test]
fn p7_errored_proof_call_is_not_proof() {
    let d = TempDir::new().unwrap();
    let errored = (
        "Bash",
        json!({"command": "python -m pytest tests/test_a.py -q"}),
        "12 passed",
        true,
    );
    assert_eq!(ids(&p(d.path(), DONE, &[edit_step(), errored])), ["P7"]);
}

#[test]
fn p7_done_claim_as_question_passes() {
    let d = TempDir::new().unwrap();
    let reply = "แก้แล้วใช่ไหม ถ้ายังไม่ครบตรงไหนบอกได้เลย";
    assert_eq!(p(d.path(), reply, &[edit_step()]), []);
}

#[test]
fn p7_summary_without_edit_passes() {
    let d = TempDir::new().unwrap();
    let reply = "สรุปงานที่คุยกันไว้ งานเดิมเสร็จแล้วตั้งแต่เมื่อวานนี้";
    let read = (
        "Read",
        json!({"file_path": "C:/repo/app.py"}),
        "x = 1",
        false,
    );
    assert_eq!(p(d.path(), reply, &[read]), []);
}

#[test]
fn p7_flat_passing_exit_code_is_proof() {
    let d = TempDir::new().unwrap();
    let t = flat_trace(
        d.path(),
        &[
            (
                "edit_files",
                json!({"files": [{"path": "app.py"}]}),
                json!("ok"),
            ),
            (
                "run_terminal_command",
                json!({"command": "python -m pytest tests/test_a.py"}),
                json!({"command": "pytest", "stdout": "12 passed", "exitCode": 0}),
            ),
        ],
    );
    assert_eq!(
        check(C {
            reply: Some(DONE),
            trace: Some(&t),
            ..C::default()
        }),
        []
    );
}

#[test]
fn p7_flat_nonzero_exit_code_is_not_proof() {
    let d = TempDir::new().unwrap();
    let t = flat_trace(
        d.path(),
        &[
            (
                "edit_files",
                json!({"files": [{"path": "app.py"}]}),
                json!("ok"),
            ),
            (
                "run_terminal_command",
                json!({"command": "python -m pytest tests/test_a.py"}),
                json!({"command": "pytest", "stdout": "1 failed, 11 passed", "exitCode": 1}),
            ),
        ],
    );
    assert_eq!(
        ids(&check(C {
            reply: Some(DONE),
            trace: Some(&t),
            ..C::default()
        })),
        ["P7"]
    );
}

#[test]
fn p7_docs_only_turn_needs_no_proof() {
    // The rules pack asks a docs-only change to end without tests.
    let d = TempDir::new().unwrap();
    let steps = [
        (
            "Edit",
            json!({"file_path": "C:/repo/docs/x.md"}),
            "Edited 1 file",
            false,
        ),
        (
            "Write",
            json!({"file_path": "C:/repo/README.md", "content": "x"}),
            "ok",
            false,
        ),
    ];
    assert_eq!(p(d.path(), "อัปเดต docs เสร็จแล้ว", &steps), []);
}

#[test]
fn p7_still_fires_when_code_was_edited_beside_docs() {
    let d = TempDir::new().unwrap();
    let steps = [
        edit_step(),
        (
            "Edit",
            json!({"file_path": "C:/repo/docs/x.md"}),
            "Edited 1 file",
            false,
        ),
    ];
    assert_eq!(ids(&p(d.path(), "อัปเดต docs เสร็จแล้ว", &steps)), ["P7"]);
}

#[test]
fn p7_evidence_names_the_last_edit() {
    let d = TempDir::new().unwrap();
    let f = p(d.path(), DONE, &[edit_step()]);
    assert_eq!(
        f[0].evidence,
        "“แก้แล้ว” — ไม่มี test/build/push ที่ผ่านหลัง `Edit` (app.py)"
    );
}

// The post-turn notice
#[test]
fn notice_is_one_folded_orange_detail_only_on_findings() {
    let bad = check(C {
        reply: Some(ENGLISH),
        ..C::default()
    });
    let notice = rule_check::notice("j1", &bad).expect("a finding posts a notice");
    assert_eq!(notice.headline, "⚠️ backend ไม่ทำตามกฎ 1 ข้อ (job j1)");
    assert_eq!(notice.color, Some(0xE6_7E_22));
    assert!(notice.embed, "the report is an embed body");
    assert_eq!(notice.label, bot::held_notice::show_detail());
    assert!(notice.body.starts_with("❌ **R1**"));
    assert!(rule_check::notice("j2", &check(C::default())).is_none());
}

#[test]
fn a_long_notice_keeps_the_whole_report() {
    let long = "ก".repeat(1500);
    let many: Vec<Finding> = (0..8)
        .map(|_| Finding {
            rule: "R4",
            title: "commit ใน repo ที่ห้าม commit",
            evidence: long.clone(),
        })
        .collect();
    let notice = rule_check::notice("j3", &many).expect("notice");
    // held_notice splits it on expand (embed_parts), never truncates.
    assert_eq!(notice.body, rule_check::format_report(&many));
}
