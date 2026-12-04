//! `learning.rs`: clustering, rate limit, fail stats, test
//! cases, verdicts, the advisory judge, the 👍/👎 overlay, plus: `!learn` uses
//! a topic prompt (not the failure prompt), a rate-limited judge replies once, the judge sees
//! drafts only and runs fresh on the harness, approve swaps a v2 atomically, auto-learning
//! writes drafts and `learned_clusters` rows. Doc: `docs/learning.md`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bot::backends::ANVIL;
use bot::feedback::{Feedback, set_feedback};
use bot::learning::{
    JUDGE_MAX_CASES, Learning, Limiter, Teacher, cluster_key, failure_clusters, is_failure,
    is_success, judge_prompt, parse_verdict, run_judge, skill_fail_stats, skill_test_cases,
    success_clusters, test_cases_from, write_draft,
};
use bot::skills::{Host, Library, Skills, command, parse};
use memory::experience::{Limits, Record, Turn, load_experience, record_experience};
use rusqlite::Connection;

const CID: u64 = 111;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn open(dir: &Path) -> Connection {
    common::store::open(&dir.join("bot.db"), &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap()
}

/// A turn: channel 111, backend claude, "fix the parser" / "done ok".
fn turn(job: &str, status: &str, prompt: &str, result: &str) -> Turn {
    Turn {
        job_id: job.to_owned(),
        channel: CID as i64,
        backend: "claude".to_owned(),
        prompt: prompt.to_owned(),
        result: result.to_owned(),
        status: status.to_owned(),
        ..Turn::default()
    }
}

fn add(conn: &mut Connection, turn: &Turn, ts: f64) {
    record_experience(conn, turn, ts, &Limits::default()).unwrap();
}

fn records(conn: &Connection) -> Vec<Record> {
    load_experience(conn).unwrap()
}

#[derive(Default)]
struct FakeTeacher {
    answer: Mutex<String>,
    calls: Mutex<Vec<(String, String, bool)>>,
}

impl FakeTeacher {
    fn answering(answer: &str) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer.to_owned()),
            ..Self::default()
        })
    }
    fn calls(&self) -> Vec<(String, String, bool)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Teacher for FakeTeacher {
    fn teach(&self, backend: &str, prompt: &str, fresh: bool) -> String {
        self.calls
            .lock()
            .unwrap()
            .push((backend.to_owned(), prompt.to_owned(), fresh));
        self.answer.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct FakeHost {
    said: Mutex<Vec<String>>,
}

impl FakeHost {
    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }
}

impl Host for FakeHost {
    fn backend(&self) -> String {
        "claude".into()
    }
    fn display_name(&self, backend: &str) -> String {
        format!("Name of {backend}")
    }
    async fn side_turn(&self, _prompt: String) -> String {
        String::new()
    }
    async fn say(&self, text: &str) -> Option<u64> {
        let mut said = self.said.lock().unwrap();
        said.push(text.to_owned());
        Some(said.len() as u64)
    }
    async fn delete(&self, _message: u64) {}
    async fn react(&self, _emoji: &str, _on: bool) {}
    fn start(&self, _prompt: String) {}
}

struct Rig {
    teacher: Arc<FakeTeacher>,
    learning: Arc<Learning>,
    skills: Skills,
    tmp: tempfile::TempDir,
}

impl Rig {
    fn new(answer: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let teacher = FakeTeacher::answering(answer);
        let learning = Arc::new(Learning::new(
            tmp.path().join("skills"),
            open(tmp.path()),
            teacher.clone(),
        ));
        let skills = Skills::new(Some(tmp.path().join("skills")), open(tmp.path()));
        skills.set_learning(learning.clone());
        Self {
            tmp,
            teacher,
            learning,
            skills,
        }
    }
    fn dir(&self) -> std::path::PathBuf {
        self.tmp.path().join("skills")
    }
    fn conn(&self) -> Connection {
        open(self.tmp.path())
    }
    fn write(&self, name: &str, text: &str) {
        let dir = self.dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir().join(name).join("SKILL.md")).unwrap()
    }
}

// ── clustering ──────────────────────────────────────────────────────

#[test]
fn cluster_key_normalizes() {
    let a = cluster_key("error: crash at line 123, file foo.py");
    let b = cluster_key("Error:  crash at line 456,\nfile foo.py");
    assert_eq!(a, b, "digits -> #, case/whitespace collapsed");
    assert_eq!(a, "error: crash at line #, file foo.py");
    assert!(cluster_key(&"x".repeat(300)).chars().count() <= 140);
}

#[test]
fn failure_clusters_groups_by_key() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    for i in 0..3 {
        add(
            &mut conn,
            &turn(&format!("j{i}"), "error", "fix", "crash at 42"),
            t - i as f64,
        );
    }
    add(
        &mut conn,
        &turn("j3", "error", "fix", "different error"),
        t - 3.0,
    );
    add(&mut conn, &turn("j4", "done", "fix", "done ok"), t - 4.0);
    let clusters = failure_clusters(&records(&conn), t, 3, 7);
    assert_eq!(clusters.len(), 1);
    assert_eq!(clusters[0].count, 3);
    assert_eq!(clusters[0].backend, "claude");
    assert_eq!(clusters[0].channel, CID as i64);
    assert_eq!(clusters[0].signature(), "claude|crash at #");
}

#[test]
fn failure_clusters_skip_turns_outside_the_window() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    for i in 0..3 {
        add(
            &mut conn,
            &turn(&format!("j{i}"), "error", "fix", "crash at 42"),
            t - 8.0 * 86400.0 - i as f64,
        );
    }
    assert!(failure_clusters(&records(&conn), t, 3, 7).is_empty());
}

#[test]
fn teacher_rate_limit() {
    let limiter = Limiter::default();
    let hour = Duration::from_secs(3600);
    assert!(!limiter.limited(111, hour), "first call ok");
    assert!(limiter.limited(111, hour), "blocked");
    assert!(!limiter.limited(222, hour), "other channel ok");
}

#[test]
fn skill_fail_stats_counts_turns_with_the_skill_active() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    for i in 0..4 {
        let mut tr = turn(
            &format!("j{i}"),
            if i < 2 { "error" } else { "done" },
            "fix",
            "r",
        );
        tr.active_skills = Some(vec!["ponytail".into()]);
        add(&mut conn, &tr, t - i as f64);
    }
    add(&mut conn, &turn("j9", "error", "fix", "r"), t);
    assert_eq!(skill_fail_stats(&records(&conn), "ponytail", t), (4, 2));
}

// ── test cases + judge ──────────────────────────────────────────────

fn prompts(conn: &mut Connection, list: &[&str]) -> Vec<Record> {
    let t = now();
    for (i, p) in list.iter().enumerate() {
        add(conn, &turn(&format!("p{i}"), "error", p, "x"), t + i as f64);
    }
    records(conn)
}

#[test]
fn test_cases_come_from_the_cluster_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let turns = prompts(
        &mut conn,
        &["fix   the parser", "fix the parser", "handle an empty file"],
    );
    assert_eq!(
        test_cases_from(&turns),
        ["fix the parser", "handle an empty file"]
    );
}

#[test]
fn test_cases_are_capped() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let list: Vec<String> = (0..20).map(|i| format!("task {i}")).collect();
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    let turns = prompts(&mut conn, &refs);
    assert_eq!(test_cases_from(&turns).len(), JUDGE_MAX_CASES);
}

#[test]
fn a_draft_carries_its_test_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let turns = prompts(&mut conn, &["fix the parser"]);
    let dir = tmp.path().join("skills");
    assert!(write_draft(
        &dir,
        "drafted-skill",
        "---\nname: drafted-skill\n---\nbody text\n",
        "experience",
        Some("claude|k"),
        &test_cases_from(&turns),
    ));
    let loaded = Library::new(Some(dir)).load("drafted-skill").unwrap();
    assert!(loaded.is_draft());
    assert_eq!(loaded.meta["source"], "experience");
    assert_eq!(loaded.meta["cluster"], "claude|k");
    assert_eq!(skill_test_cases(&loaded.meta), ["fix the parser"]);
    assert_eq!(loaded.body, "body text");
}

#[test]
fn an_invalid_draft_name_is_not_written() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(!write_draft(
        tmp.path(),
        "../escape",
        "body",
        "experience",
        None,
        &[]
    ));
}

#[test]
fn test_cases_round_trip_through_the_frontmatter() {
    let meta = parse("---\nname: x\ntest_cases: [\"a case\", \"another  case\"]\n---\nbody\n").meta;
    assert_eq!(skill_test_cases(&meta), ["a case", "another case"]);
}

#[test]
fn a_pipe_separated_list_is_accepted_too() {
    let meta = parse("---\nname: x\ntest_cases: one | two\n---\nbody\n").meta;
    assert_eq!(skill_test_cases(&meta), ["one", "two"]);
}

#[test]
fn no_test_cases_is_an_empty_list() {
    let meta = parse("---\nname: x\n---\nbody\n").meta;
    assert!(skill_test_cases(&meta).is_empty());
}

// ── verdict parsing ─────────────────────────────────────────────────

#[test]
fn verdict_parsing() {
    assert_eq!(parse_verdict("VERDICT: pass - covers both cases").0, "pass");
    assert_eq!(
        parse_verdict("VERDICT: reject - contradicts case 2").0,
        "reject"
    );
    assert_eq!(
        parse_verdict("noise\nVERDICT: revise - too vague\nmore noise").0,
        "revise"
    );
}

#[test]
fn verdict_reason_is_captured() {
    assert_eq!(
        parse_verdict("verdict: Revise — restates   the task."),
        ("revise".to_owned(), "restates the task".to_owned())
    );
}

#[test]
fn an_unparseable_answer_never_passes() {
    for answer in ["I think it's fine honestly", "", "VERDICT: looks-good"] {
        assert_eq!(
            parse_verdict(answer),
            (
                "revise".to_owned(),
                "judge did not answer in the required format".to_owned()
            )
        );
    }
}

// ── the judge is advisory ───────────────────────────────────────────

#[test]
fn judge_records_its_verdict_without_approving() {
    let rig = Rig::new("VERDICT: pass - looks right");
    rig.write(
        "judged-skill",
        "---\nname: judged-skill\nstatus: draft\ntest_cases: [\"a case\"]\n---\nbody\n",
    );
    let verdict = run_judge(&rig.dir(), "judged-skill", rig.teacher.as_ref());
    assert_eq!(verdict, Some(("pass".into(), "looks right".into())));
    let calls = rig.teacher.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, ANVIL, "the judge runs on the harness");
    assert!(calls[0].2, "in a fresh session");
    let meta = parse(&rig.read("judged-skill")).meta;
    assert_eq!(meta["judge"], "pass - looks right");
    assert!(meta.contains_key("judged_at"));
    assert_eq!(meta["status"], "draft", "the gate did not move");
}

#[test]
fn a_reject_verdict_also_leaves_the_draft_alone() {
    let rig = Rig::new("VERDICT: reject - wrong advice");
    rig.write(
        "bad-skill",
        "---\nname: bad-skill\nstatus: draft\ntest_cases: [\"a case\"]\n---\nbody\n",
    );
    assert_eq!(
        run_judge(&rig.dir(), "bad-skill", rig.teacher.as_ref())
            .unwrap()
            .0,
        "reject"
    );
    assert_eq!(parse(&rig.read("bad-skill")).meta["status"], "draft");
}

#[test]
fn judge_of_a_missing_skill_is_none() {
    let rig = Rig::new("VERDICT: pass - x");
    assert_eq!(
        run_judge(&rig.dir(), "no-such-skill", rig.teacher.as_ref()),
        None
    );
    assert!(rig.teacher.calls().is_empty());
}

#[test]
fn a_backend_error_produces_no_verdict() {
    let rig = Rig::new("❌ backend ล้มเหลว");
    rig.write(
        "err-skill",
        "---\nname: err-skill\nstatus: draft\ntest_cases: [\"c\"]\n---\nb\n",
    );
    assert_eq!(
        run_judge(&rig.dir(), "err-skill", rig.teacher.as_ref()),
        None
    );
    assert!(!parse(&rig.read("err-skill")).meta.contains_key("judge"));
}

#[test]
fn the_judge_prompt_carries_the_cases() {
    let prompt = judge_prompt("x", "the body", &["case one".into(), "case two".into()]);
    assert!(prompt.contains("1. case one") && prompt.contains("2. case two"));
    assert!(prompt.contains("the body"));
    assert!(prompt.contains("VERDICT:"));
    assert!(judge_prompt("x", "b", &[]).contains("(none)"));
}

// ── owner feedback overlay ──────────────────────────────────────────

#[test]
fn is_failure_and_success_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    add(&mut conn, &turn("j1", "done", "p", "ok"), t);
    add(&mut conn, &turn("j3", "error", "p", "bad"), t);
    let rows = records(&conn);
    let done = rows.iter().find(|r| r.job_id == "j1").unwrap().clone();
    let error = rows.iter().find(|r| r.job_id == "j3").unwrap().clone();
    let mut flagged = done.clone();
    flagged.job_id = "j2".into();
    flagged.error_flags.is_error = true;

    assert!(!is_failure(&done));
    assert!(is_failure(&flagged));
    assert!(is_failure(&error));
    assert!(is_success(&done));
    assert!(!is_success(&flagged));
    assert!(!is_success(&error));
    // The row's verdict (owner 👍/👎 or the verify gate) beats the status.
    for entry in [&done, &flagged, &error] {
        let mut down = entry.clone();
        down.verified = Some(false);
        let mut up = entry.clone();
        up.verified = Some(true);
        assert!(is_failure(&down) && !is_success(&down));
        assert!(is_success(&up) && !is_failure(&up));
    }
}

/// ROADMAP §5.4: `experience.verified` is the one verdict source. A verify-gate red with no owner
/// mark is a failure (the old overlay ignored it), an owner 👍 beats it, and the owner's clear
/// restores the gate's red, all read back from the store.
#[test]
fn the_rows_verified_is_the_one_verdict_learning_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    let mut red = turn("j1", "done", "fix the parser", "all good");
    red.verified = Some(false);
    add(&mut conn, &red, t);
    assert_eq!(failure_clusters(&records(&conn), t, 1, 7).len(), 1);
    assert!(success_clusters(&records(&conn), t, 1, 7, 0.5).is_empty());
    assert!(set_feedback(&mut conn, "j1", Some(Feedback::Up), t));
    assert!(failure_clusters(&records(&conn), t, 1, 7).is_empty());
    assert_eq!(success_clusters(&records(&conn), t, 1, 7, 0.5).len(), 1);
    assert!(set_feedback(&mut conn, "j1", None, t + 1.0));
    assert_eq!(failure_clusters(&records(&conn), t, 1, 7).len(), 1);
}

#[test]
fn owner_down_makes_done_turn_a_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    add(
        &mut conn,
        &turn("j1", "done", "fix the parser", "all good"),
        t,
    );
    assert!(set_feedback(&mut conn, "j1", Some(Feedback::Down), t));
    let failures = failure_clusters(&records(&conn), t, 1, 7);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].count, 1);
    assert_eq!(failures[0].turns[0].job_id, "j1");
    assert!(success_clusters(&records(&conn), t, 1, 7, 0.5).is_empty());
}

#[test]
fn owner_up_removes_error_turn_from_failures() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    add(
        &mut conn,
        &turn("j1", "error", "fix the parser", "crash at 42"),
        t,
    );
    assert_eq!(failure_clusters(&records(&conn), t, 1, 7).len(), 1);
    assert!(set_feedback(&mut conn, "j1", Some(Feedback::Up), t));
    assert!(failure_clusters(&records(&conn), t, 1, 7).is_empty());
}

#[test]
fn owner_up_makes_error_turn_a_success_candidate() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    add(
        &mut conn,
        &turn("j1", "error", "fix the parser", "ok after retry"),
        t,
    );
    assert!(set_feedback(&mut conn, "j1", Some(Feedback::Up), t));
    let wins = success_clusters(&records(&conn), t, 1, 7, 0.5);
    assert_eq!(wins.len(), 1);
    assert_eq!(wins[0].count, 1);
    assert_eq!(wins[0].turns[0].job_id, "j1");
    assert_eq!(wins[0].signature(), "success|claude|fix parser");
}

#[test]
fn no_feedback_keeps_old_classification() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    for i in 0..2 {
        add(
            &mut conn,
            &turn(&format!("j{i}"), "error", "x", "crash at 42"),
            t - i as f64,
        );
    }
    add(
        &mut conn,
        &turn("j5", "done", "fix the parser", "ok"),
        t - 5.0,
    );
    let failures = failure_clusters(&records(&conn), t, 2, 7);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].count, 2);
    assert_eq!(success_clusters(&records(&conn), t, 1, 7, 0.5).len(), 1);
}

#[test]
fn success_clusters_join_similar_prompts_and_drop_thin_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = open(tmp.path());
    let t = now();
    for (i, p) in [
        "please fix the parser module",
        "ช่วย fix the parser module หน่อย",
        "fix parser module now",
        "ok",
        "deploy the website",
    ]
    .iter()
    .enumerate()
    {
        add(
            &mut conn,
            &turn(&format!("j{i}"), "done", p, "ok"),
            t + i as f64,
        );
    }
    let wins = success_clusters(&records(&conn), t + 10.0, 1, 7, 0.5);
    assert_eq!(wins.len(), 2, "parser trio + deploy; `ok` is too thin");
    assert_eq!(wins[0].count, 3);
    assert_eq!(wins[0].key, "fix module parser");
}

// ── !learn ──────────────────────────────────────────────────────────

const DRAFT: &str =
    "---\nname: parser-guard\ndescription: guard the parser\n---\nUse when parsing.";

#[tokio::test]
async fn learn_uses_a_topic_prompt_and_writes_a_draft() {
    let rig = Rig::new(DRAFT);
    {
        let mut conn = rig.conn();
        let t = now();
        add(
            &mut conn,
            &turn("j1", "done", "fix the parser", "parser fixed"),
            t,
        );
        add(
            &mut conn,
            &turn("j2", "error", "parser again", "crash"),
            t + 1.0,
        );
        add(&mut conn, &turn("j3", "done", "unrelated", "ok"), t + 2.0);
    }
    let host = FakeHost::default();
    rig.learning
        .learn_command(&host, CID, "!learn Parser")
        .await;

    let calls = rig.teacher.calls();
    assert_eq!(calls.len(), 1);
    let (backend, prompt, fresh) = &calls[0];
    assert_eq!(backend, "claude", "the thread's backend teaches");
    assert!(!fresh);
    assert!(
        !prompt.contains("hit the same failure"),
        "not the failure-cluster prompt: {prompt}"
    );
    assert!(prompt.contains("`Parser`"), "the topic is named: {prompt}");
    assert!(prompt.contains("(succeeded)") && prompt.contains("(failed)"));
    assert_english_teacher_prompt(prompt);
    assert!(!prompt.contains("unrelated"));
    assert_eq!(
        host.said(),
        [
            "⏳ กำลังให้ backend สอนเขียน skill เกี่ยวกับ `Parser`...".to_owned(),
            "📝 สร้าง skill draft `parser-guard` เกี่ยวกับ `Parser` แล้ว — ตรวจแล้ว approve ด้วย `!skill approve parser-guard`".to_owned(),
        ]
    );
    let meta = parse(&rig.read("parser-guard")).meta;
    assert_eq!(meta["status"], "draft");
    assert_eq!(meta["source"], "experience");
    assert_eq!(
        skill_test_cases(&meta),
        ["fix the parser", "parser again"],
        "the judge has something to hold the draft to"
    );
}

#[tokio::test]
async fn learn_rate_limit_replies_once() {
    let rig = Rig::new(DRAFT);
    add(
        &mut rig.conn(),
        &turn("j1", "done", "fix the parser", "ok"),
        now(),
    );
    let host = FakeHost::default();
    rig.learning
        .learn_command(&host, CID, "!learn parser")
        .await;
    let before = host.said().len();
    rig.learning
        .learn_command(&host, CID, "!learn parser")
        .await;
    assert_eq!(
        host.said()[before..],
        ["⏳ ยังอยู่ในช่วงจำกัดการสร้าง skill draft ของเธรดนี้ (รอ 10 นาที ระหว่างครั้ง) — กันการเรียก backend ที่เสียเงินซ้ำ ๆ".to_owned()]
    );
    assert_eq!(rig.teacher.calls().len(), 1);
}

#[tokio::test]
async fn learn_without_experience_spends_no_rate_limit() {
    let rig = Rig::new(DRAFT);
    add(
        &mut rig.conn(),
        &turn("j1", "done", "fix the parser", "ok"),
        now(),
    );
    let host = FakeHost::default();
    rig.learning.learn_command(&host, CID, "!learn zzz").await;
    assert!(host.said()[0].starts_with("ยังไม่มีประสบการณ์"));
    rig.learning
        .learn_command(&host, CID, "!learn parser")
        .await;
    assert_eq!(
        rig.teacher.calls().len(),
        1,
        "the typo did not burn the window"
    );
}

#[tokio::test]
async fn learn_without_topic_shows_usage() {
    let rig = Rig::new(DRAFT);
    let host = FakeHost::default();
    rig.learning.learn_command(&host, CID, "!learn   ").await;
    assert!(host.said()[0].starts_with("ใช้: `!learn <หัวข้อ>`"));
    assert!(rig.teacher.calls().is_empty());
}

// ── !skill judge|approve|reject ─────────────────────────────────────

#[tokio::test]
async fn skill_judge_replies_with_a_verdict_line_and_is_rate_limited_once() {
    let rig = Rig::new("VERDICT: pass - looks right");
    for name in ["one-draft", "two-draft"] {
        rig.write(
            name,
            &format!("---\nname: {name}\nstatus: draft\ntest_cases: [\"a case\"]\n---\nbody\n"),
        );
    }
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill judge one-draft").await;
    assert_eq!(
        host.said(),
        [
            "⏳ กำลังให้ backend รีวิว `one-draft` เทียบ 1 test case...".to_owned(),
            "✅ VERDICT: pass — looks right\nเป็นความเห็นเท่านั้น ยังต้อง `!skill approve one-draft` เองถึงจะใช้ได้".to_owned(),
        ]
    );
    command(&rig.skills, &host, CID, "!skill judge two-draft").await;
    assert_eq!(
        host.said()[2..],
        ["รอสักครู่ — judge เพิ่งรันไป (rate limit)".to_owned()],
        "one reply, no ⏳ and no ❌"
    );
    assert_eq!(rig.teacher.calls().len(), 1);
}

#[tokio::test]
async fn skill_judge_sees_drafts_only() {
    let rig = Rig::new("VERDICT: pass - x");
    rig.write(
        "live-skill",
        "---\nname: live-skill\ntest_cases: [\"a\"]\n---\nbody\n",
    );
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill judge live-skill").await;
    command(&rig.skills, &host, CID, "!skill judge scrutinize").await;
    command(&rig.skills, &host, CID, "!skill judge nope").await;
    assert_eq!(
        host.said(),
        [
            "ℹ️ judge รีวิวได้แค่ skill draft — `live-skill` สถานะ `active`".to_owned(),
            "ℹ️ judge รีวิวได้แค่ skill draft — `scrutinize` สถานะ `active`".to_owned(),
            "❌ ไม่เจอ skill `nope`".to_owned(),
        ]
    );
    assert!(rig.teacher.calls().is_empty());
}

#[tokio::test]
async fn skill_judge_without_cases_explains() {
    let rig = Rig::new("VERDICT: pass - x");
    rig.write("bare", "---\nname: bare\nstatus: draft\n---\nbody\n");
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill judge bare").await;
    assert!(host.said()[0].starts_with("ℹ️ skill `bare` ไม่มี `test_cases:`"));
}

#[tokio::test]
async fn skill_approve_promotes_a_draft() {
    let rig = Rig::new("");
    rig.write(
        "my-draft",
        "---\nname: my-draft\nstatus: draft\n---\nbody\n",
    );
    rig.write("live", "---\nname: live\n---\nbody\n");
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill approve my-draft").await;
    command(&rig.skills, &host, CID, "!skill approve live").await;
    command(&rig.skills, &host, CID, "!skill approve").await;
    assert_eq!(
        host.said(),
        [
            "✅ อนุมัติ skill `my-draft` แล้ว — พร้อมใช้ (`!skill on my-draft` หรือ `!skill my-draft`)"
                .to_owned(),
            "ℹ️ skill `live` ไม่ได้เป็น draft (สถานะปัจจุบัน: `active`)".to_owned(),
            "ใช้: `!skill approve <name>` — เลื่อน skill draft ขึ้นเป็น active".to_owned(),
        ]
    );
    assert_eq!(parse(&rig.read("my-draft")).meta["status"], "active");
}

#[tokio::test]
async fn skill_approve_of_a_v2_replaces_the_original() {
    let rig = Rig::new("");
    rig.write("helper", "---\nname: helper\n---\nold body\n");
    rig.write(
        "helper-v2",
        "---\nname: helper-v2\nstatus: draft\nreplaces: helper\nversion: 2\n---\nnew body\n",
    );
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill approve helper-v2").await;
    assert_eq!(
        host.said(),
        [
            "✅ อนุมัติ v2 ของ skill `helper` แล้ว — แทนที่ตัวเดิมแล้ว (ใช้ชื่อเดิมได้เลย: `!skill on helper`)"
                .to_owned()
        ]
    );
    let skill = parse(&rig.read("helper"));
    assert_eq!(skill.body, "new body");
    assert_eq!(skill.meta["status"], "active");
    assert_eq!(skill.meta["version"], "2");
    assert!(!rig.dir().join("helper-v2").exists());
    let leftovers: Vec<_> = std::fs::read_dir(rig.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, ["helper"], "no backup or temp dir left");
}

#[tokio::test]
async fn skill_reject_deletes_drafts_only() {
    let rig = Rig::new("");
    rig.write("bad", "---\nname: bad\nstatus: draft\n---\nbody\n");
    rig.write("live", "---\nname: live\n---\nbody\n");
    let host = FakeHost::default();
    command(&rig.skills, &host, CID, "!skill reject bad").await;
    command(&rig.skills, &host, CID, "!skill reject live").await;
    assert_eq!(
        host.said(),
        [
            "🗑️ ลบ skill draft `bad` ทิ้งแล้ว".to_owned(),
            "ℹ️ `live` ไม่ใช่ draft — ลบได้แค่ draft (กันลบ skill ที่ใช้งานอยู่)".to_owned(),
        ]
    );
    assert!(!rig.dir().join("bad").exists());
    assert!(rig.dir().join("live").exists());
}

// ── auto-learning ───────────────────────────────────────────────────

fn learned(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare("SELECT signature, skill FROM learned_clusters ORDER BY signature")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn auto_learns_a_repeated_failure_once() {
    let rig = Rig::new("---\nname: crash-guard\n---\nbody");
    {
        let mut conn = rig.conn();
        let t = now();
        for i in 0..3 {
            add(
                &mut conn,
                &turn(&format!("j{i}"), "error", "build it", "crash at 42"),
                t + i as f64,
            );
        }
    }
    let notices = rig.learning.auto(true).await;
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].starts_with("📝 เจอ error แบบเดิมซ้ำ (3 ครั้ง บน `"),
        "{notices:?}"
    );
    assert!(notices[0].contains("`!skill approve crash-guard`"));
    assert_eq!(
        learned(&rig.conn()),
        [("claude|crash at #".to_owned(), "crash-guard".to_owned())]
    );
    let meta = parse(&rig.read("crash-guard")).meta;
    assert_eq!(meta["status"], "draft");
    assert_eq!(meta["cluster"], "claude|crash at #");
    assert_eq!(skill_test_cases(&meta), ["build it"]);
    assert!(rig.learning.auto(true).await.is_empty(), "already learned");
    assert_eq!(rig.teacher.calls().len(), 1);
    let prompt = &rig.teacher.calls()[0].1;
    assert!(prompt.contains("hit the same failure 3 times"), "{prompt}");
    assert_english_teacher_prompt(prompt);
}

#[tokio::test]
async fn auto_learns_a_repeated_success_on_a_done_turn() {
    let rig = Rig::new("no front matter here");
    {
        let mut conn = rig.conn();
        let t = now();
        for i in 0..3 {
            add(
                &mut conn,
                &turn(&format!("j{i}"), "done", "fix the parser module", "ok"),
                t + i as f64,
            );
        }
    }
    assert!(
        rig.learning.auto(true).await.is_empty(),
        "error pass ignores wins"
    );
    let notices = rig.learning.auto(false).await;
    assert_eq!(notices.len(), 1);
    assert!(notices[0].starts_with("📗 งานแบบนี้ทำสำเร็จซ้ำ 3 ครั้ง บน `"));
    let name = "fix-module-parser";
    assert!(notices[0].contains(&format!("`{name}`")), "{notices:?}");
    assert_eq!(parse(&rig.read(name)).meta["source"], "experience-success");
    let prompt = &rig.teacher.calls()[0].1;
    assert!(prompt.contains("succeeded every time"), "{prompt}");
    assert_english_teacher_prompt(prompt);
    assert_eq!(
        learned(&rig.conn()),
        [(
            "success|claude|fix module parser".to_owned(),
            name.to_owned()
        )]
    );
}

#[tokio::test]
async fn auto_drafts_a_v2_of_a_struggling_skill() {
    let rig = Rig::new("---\nname: whatever\n---\nbetter body");
    rig.write("helper", "---\nname: helper\n---\nold body\n");
    {
        let mut conn = rig.conn();
        let t = now();
        let words = ["alpha", "beta", "gamma", "delta"];
        for i in 0..10 {
            let error = i < 4;
            let result = words
                .get(i)
                .map_or_else(|| "ok".to_owned(), |w| format!("{w} broke"));
            let mut tr = turn(
                &format!("j{i}"),
                if error { "error" } else { "done" },
                "x",
                &result,
            );
            tr.active_skills = Some(vec!["helper".into()]);
            add(&mut conn, &tr, t + i as f64);
        }
    }
    let notices = rig.learning.auto(true).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0]
            .starts_with("📝 skill `helper` ล้มเหลว 4/10 เทิร์นที่ใช้มัน — สร้าง draft v2 (`helper-v2`)")
    );
    let meta = parse(&rig.read("helper-v2")).meta;
    assert_eq!(meta["status"], "draft");
    assert_eq!(meta["replaces"], "helper");
    assert_eq!(meta["version"], "2");
    let prompt = &rig.teacher.calls()[0].1;
    assert!(prompt.contains("old body") && prompt.contains("alpha broke"));
    assert_english_teacher_prompt(prompt);
}

/// Owner 2026-10-31: the bot's prompt text to a backend is English only (the owner's own
/// words inside the samples may be any language). The samples here are ASCII, so no Thai at all.
fn assert_english_teacher_prompt(prompt: &str) {
    assert!(
        !prompt
            .chars()
            .any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
        "{prompt}"
    );
    assert!(prompt.contains("Writing rules:"), "{prompt}");
}
