//! The prompt-eval card, picker, `!eval` command, render helpers and the run driver
//! (docs/prompt-eval.md).

use crate::fake;
use crate::models_fake;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::cards::Cards;
use bot::live_progress::Activity;
use bot::model_pick;
use bot::out::{Edit, Message, MessageRef};
use bot::prompt_eval::embeds::{self, live_token_stats, progress_embed, prompt_list_lines};
use bot::prompt_eval::report::ArmOutcome;
use bot::prompt_eval::run::{self, Active};
use bot::prompt_eval::{self as pe, Config, Eval, EvalHost};
use bot::prompt_eval_ui::{self as ui, EvalUi, Reply};
use serde_json::{Value, json};
use twilight_model::channel::message::component::{Button, SelectMenu};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

/// Distinct thread per test: the run registry is process-global.
fn next_channel() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(91_000);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

struct Host {
    root: PathBuf,
    fail_prepare: bool,
    panic_prepare: bool,
    /// Score the judge turn answers with.
    judge_score: i64,
    /// A Claude stream line the task turn writes to its job stdout, then lingers on.
    task_stdout: Option<String>,
    repos: Mutex<std::collections::HashMap<u64, PathBuf>>,
    killed: Mutex<Vec<String>>,
}

impl EvalHost for Host {
    fn run(
        &self,
        _backend: &str,
        _prompt: &str,
        channel: u64,
        job: &str,
    ) -> Result<String, String> {
        // Longer than the queue's 50 ms edit spacing, so each phase's card edit lands.
        std::thread::sleep(Duration::from_millis(60));
        if let (true, Some(line)) = (job.ends_with("-task"), &self.task_stdout) {
            let stdout = bot::session::job_io_paths(&self.session_dir(channel), job).0;
            std::fs::write(stdout, line).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }
        match job.rsplit('-').next().unwrap_or_default() {
            "prime" => Ok("READY".into()),
            "task" => {
                if let Some(repo) = self.repos.lock().unwrap().get(&channel) {
                    std::fs::write(repo.join("index.html"), "<html></html>\n").unwrap();
                }
                Ok("done".into())
            }
            _ => Ok(format!(
                r#"{{"score": {0}, "breakdown": {{"all": {0}}}, "issues": [], "verdict": "fine"}}"#,
                self.judge_score
            )),
        }
    }
    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String> {
        assert!(!self.panic_prepare, "host exploded");
        if self.fail_prepare {
            return Err("disk full".into());
        }
        let dir = self.session_dir(channel);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir)
    }
    fn session_dir(&self, channel: u64) -> PathBuf {
        self.root.join("sessions").join(channel.to_string())
    }
    fn apply_pick(&self, _: u64, _: &str, _: Option<&str>, _: Option<&str>, _: Option<&str>) {}
    fn set_repo(&self, channel: u64, dir: &Path) {
        self.repos
            .lock()
            .unwrap()
            .insert(channel, dir.to_path_buf());
    }
    fn rules_section(&self, _: &str) -> (String, Option<String>, Option<String>) {
        ("### Evaluation rules".into(), Some("prompt".into()), None)
    }
    fn kill_job(&self, job: &str) {
        self.killed.lock().unwrap().push(job.into());
    }
    fn take_job_logs(&self, _: &str) -> Option<(String, String)> {
        None
    }
    /// The default target (`anvil`) runs a local profile here.
    fn local_url(&self, backend: &str) -> Option<String> {
        (backend == "anvil").then(|| "http://127.0.0.1:18080/v1".into())
    }
    fn llamacpp_models(&self, _: &str) -> Option<Value> {
        None
    }
    fn store_run(&self, _: &Value) -> Result<(), String> {
        Ok(())
    }
}

struct Env {
    cards: Option<Arc<Cards>>,
    ui: Arc<EvalUi>,
    discord: Arc<fake::Fake>,
    host: Arc<Host>,
    ch: u64,
    tmp: crate::scratch::Scratch,
}

impl Env {
    fn channel(&self) -> Id<ChannelMarker> {
        Id::new(self.ch)
    }
    fn suite(&self) -> PathBuf {
        self.tmp.path().join("suite")
    }
}

fn env_with(prompts: &[&str], fail_prepare: bool) -> Env {
    env_opts(prompts, fail_prepare, |_| {}, false)
}

/// `tweak` edits the host before it is shared; `with_cards` wires a self-repair card store.
fn env_opts(
    prompts: &[&str],
    fail_prepare: bool,
    tweak: impl FnOnce(&mut Host),
    with_cards: bool,
) -> Env {
    let models_fake::Env { models, tmp, .. } = models_fake::blank();
    let suite = tmp.path().join("suite");
    std::fs::create_dir_all(&suite).unwrap();
    for p in prompts {
        std::fs::write(suite.join(format!("{p}.md")), format!("Build {p}.")).unwrap();
    }
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = Arc::new(Eval::new(conn, Arc::new(models)));
    let mut cfg = Config::new(&suite, &tmp.path().join("eval-runs"));
    cfg.target_timeout = Duration::from_secs(5);
    cfg.judge_timeout = Duration::from_secs(5);
    let mut host = Host {
        root: tmp.path().to_path_buf(),
        fail_prepare,
        panic_prepare: false,
        judge_score: 80,
        task_stdout: None,
        repos: Mutex::default(),
        killed: Mutex::default(),
    };
    tweak(&mut host);
    let host = Arc::new(host);
    let cards = with_cards.then(|| {
        let conn = common::store::open(&tmp.path().join("cards.db"), &[bot::MIGRATIONS]).unwrap();
        Arc::new(Cards::new(conn))
    });
    let discord = fake::Fake::new();
    let mut eval_ui = EvalUi::new(
        store,
        cfg,
        host.clone(),
        fake::new_queue(&discord),
        cards.clone(),
    );
    eval_ui.tick = Duration::from_millis(20);
    Env {
        tmp,
        cards,
        ui: Arc::new(eval_ui),
        discord,
        host,
        ch: next_channel(),
    }
}

fn env() -> Env {
    env_with(&["alpha"], false)
}

fn embed_of(m: &Message) -> &Embed {
    &m.embeds[0]
}

fn field<'a>(e: &'a Embed, name: &str) -> Option<&'a str> {
    e.fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.value.as_str())
}

fn embed_text(e: &Embed) -> String {
    let mut parts = vec![
        e.title.clone().unwrap_or_default(),
        e.description.clone().unwrap_or_default(),
    ];
    parts.extend(e.fields.iter().map(|f| format!("{}\n{}", f.name, f.value)));
    parts.join("\n")
}

fn leaves(components: &[Component]) -> Vec<&Component> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.iter().collect::<Vec<_>>(),
            other => vec![other],
        })
        .collect()
}

fn button<'a>(m: &'a Message, label: &str) -> &'a Button {
    let found: Vec<&Button> = leaves(&m.components)
        .into_iter()
        .filter_map(|c| match c {
            Component::Button(b) if b.label.as_deref().unwrap_or("").contains(label) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1, "one button labelled {label}");
    found[0]
}

fn has_button(m: &Message, label: &str) -> bool {
    leaves(&m.components).into_iter().any(
        |c| matches!(c, Component::Button(b) if b.label.as_deref().unwrap_or("").contains(label)),
    )
}

fn select<'a>(m: &'a Message, action: &str) -> Option<&'a SelectMenu> {
    let id = format!("saengharness:eval:{action}");
    leaves(&m.components).into_iter().find_map(|c| match c {
        Component::SelectMenu(s)
            if s.custom_id == id || s.custom_id.starts_with(&format!("{id}:")) =>
        {
            Some(s)
        }
        _ => None,
    })
}

fn rows(m: &Message) -> usize {
    m.components.len()
}

async fn click(e: &Env, id: &str, values: &[&str], message: u64) {
    let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    let mut interaction = fake::interaction(Some(MessageRef {
        channel: e.channel(),
        message: Id::new(message),
    }));
    e.ui.click(e.channel(), id, &values, &mut interaction).await;
    e.ui.queue().drain(Some(Duration::from_secs(2))).await;
}

fn last_edit(e: &Env, message: u64) -> Edit {
    e.discord
        .lock()
        .edits
        .iter()
        .rev()
        .find(|(id, _)| *id == message)
        .map(|(_, edit)| edit.clone())
        .expect("an edit on the message")
}

fn edit_embed(edit: &Edit) -> &Embed {
    &edit.embeds.as_ref().expect("embeds")[0]
}

fn text_of(reply: Reply) -> String {
    match reply {
        Reply::Text(t) => t,
        other => panic!("expected text, got {other:?}"),
    }
}

// ── The card ──────────────────────────────────────────────────────

#[test]
fn card_shows_defaults() {
    let e = env();
    let card = e.ui.card(e.ch);
    let embed = embed_of(&card);
    assert_eq!(embed.title.as_deref(), Some("🧪 Prompt eval suite"));
    assert!(field(embed, "ตัวที่ถูกทดสอบ").unwrap().starts_with("`anvil`"));
    assert!(field(embed, "ตัวตรวจ/ให้คะแนน").unwrap().starts_with("`agy`"));
    assert_eq!(field(embed, "prompt ในชุด"), Some("1 ไฟล์ (ทั้งหมด)"));
    assert_eq!(field(embed, "รายการ"), Some("• `alpha.md`"));
    assert!(rows(&card) <= 5);
}

#[test]
fn card_renders_from_a_damaged_state_row() {
    let e = env();
    e.ui.store().put_raw_state(e.ch, "{not json");
    let card = e.ui.card(e.ch);
    assert!(
        field(embed_of(&card), "ตัวที่ถูกทดสอบ")
            .unwrap()
            .contains("`anvil`")
    );
}

#[test]
fn a_model_select_shows_exactly_when_the_backend_offers_choices() {
    let e = env();
    for backend in ["agy", "claude", "anvil", "anvil:box"] {
        e.ui.store().set_target(e.ch, backend).unwrap();
        e.ui.store().set_judge(e.ch, backend).unwrap();
        let card = e.ui.card(e.ch);
        let offers = model_pick::has_model_choices(&e.ui.store().models, backend);
        assert_eq!(select(&card, "target_model").is_some(), offers, "{backend}");
        assert_eq!(select(&card, "judge_model").is_some(), offers, "{backend}");
        assert!(rows(&card) <= 5, "{backend}: {} rows", rows(&card));
    }
}

#[tokio::test]
async fn local_ctx_button_toggles_when_a_slot_is_local() {
    let e = env();
    let card = e.ui.card(e.ch);
    assert!(
        button(&card, "Local ctx")
            .label
            .as_deref()
            .unwrap()
            .contains("128K")
    );
    click(&e, "saengharness:eval:local_ctx", &[], 500).await;
    let state = e.ui.store().get_state(e.ch);
    assert_ne!(state.local_ctx, "128K");
    let repainted = last_edit(&e, 500);
    assert!(leaves(repainted.components.as_ref().unwrap()).iter().any(|c| matches!(
        c,
        Component::Button(b) if b.label.as_deref() == Some(&*format!("Local ctx: {}", state.local_ctx))
    )));
}

#[test]
fn no_local_ctx_button_without_a_local_slot() {
    let e = env();
    e.ui.store().set_target(e.ch, "claude").unwrap();
    assert!(!has_button(&e.ui.card(e.ch), "Local ctx"));
}

#[tokio::test]
async fn target_select_writes_through_the_setter_and_repaints() {
    let e = env();
    let target = select(&e.ui.card(e.ch), "target").unwrap().clone();
    assert_eq!(target.custom_id, "saengharness:eval:target");
    click(&e, "saengharness:eval:target", &["claude"], 501).await;
    assert_eq!(e.ui.store().get_state(e.ch).target, "claude");
    let edit = last_edit(&e, 501);
    assert!(
        field(edit_embed(&edit), "ตัวที่ถูกทดสอบ")
            .unwrap()
            .starts_with("`claude`")
    );
}

#[tokio::test]
async fn judge_model_select_writes_through_the_setter() {
    let e = env();
    e.ui.store().set_judge(e.ch, "claude").unwrap();
    let card = e.ui.card(e.ch);
    let options = select(&card, "judge_model")
        .unwrap()
        .options
        .clone()
        .unwrap();
    let pick = options
        .iter()
        .find(|o| o.value.contains('|'))
        .unwrap()
        .value
        .clone();
    click(&e, "saengharness:eval:judge_model", &[&pick], 502).await;
    let state = e.ui.store().get_state(e.ch);
    assert_eq!(state.judge_model.as_deref(), pick.split('|').next());
}

#[test]
fn start_is_disabled_when_the_suite_is_missing() {
    let e = env_with(&[], false);
    std::fs::remove_dir_all(e.suite()).unwrap();
    let card = e.ui.card(e.ch);
    assert!(button(&card, "เริ่มรันชุดทดสอบ").disabled);
    assert!(field(embed_of(&card), "⚠️").is_some());
}

#[tokio::test]
async fn stop_buttons_are_disabled_idle_and_say_so_when_clicked() {
    let e = env();
    // No local slot: the ctx button never borrows the stop slot.
    e.ui.store().set_target(e.ch, "claude").unwrap();
    let card = e.ui.card(e.ch);
    assert!(button(&card, "หยุดหลังจบ").disabled);
    assert!(button(&card, "หยุดทันที").disabled);
    assert!(!button(&card, "เริ่มรันชุดทดสอบ").disabled);
    click(&e, "saengharness:eval:stop_now", &[], 503).await;
    assert!(
        e.discord
            .lock()
            .sent_contents()
            .iter()
            .any(|c| c == "ไม่มี eval รันอยู่")
    );
}

#[tokio::test]
async fn stop_now_kills_the_running_job_and_confirms() {
    let e = env();
    assert!(run::claim(e.ch, pe::MODE_SUITE, vec!["alpha".into()], None));
    click(&e, "saengharness:eval:stop_now", &[], 504).await;
    assert!(run::active_run(e.ch).unwrap().stop);
    let sent = e.discord.lock().sent_contents();
    assert!(sent.iter().any(|c| c.starts_with("🔴 หยุดทันที")), "{sent:?}");
    let card = e.ui.card(e.ch);
    assert!(button(&card, "เริ่มรันชุดทดสอบ").disabled);
    assert!(!button(&card, "หยุดหลังจบ").disabled);
    run::release(e.ch);
}

// ── Prompt picker ─────────────────────────────────────────────────

#[test]
fn pick_prompts_button_is_disabled_without_any_prompt() {
    let e = env_with(&[], false);
    assert!(button(&e.ui.card(e.ch), "เลือก prompt").disabled);
}

#[test]
fn picker_is_a_multiselect_with_select_all_checked_by_default() {
    let e = env();
    let picker = e.ui.picker(e.ch, Some(600), 0);
    assert!(picker.content.contains("ทุกไฟล์ (1 ไฟล์)"));
    let s = select(&picker, "pick").unwrap();
    let options = s.options.as_ref().unwrap();
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["ทั้งหมด", "alpha"]);
    assert!(options.iter().all(|o| o.default));
    assert_eq!(s.min_values, Some(0));
}

#[tokio::test]
async fn selecting_prompts_writes_through_and_repaints_the_main_card() {
    let e = env_with(&["alpha", "beta"], false);
    let picker = e.ui.picker(e.ch, Some(600), 0);
    let id = select(&picker, "pick").unwrap().custom_id.clone();
    click(&e, &id, &["beta"], 601).await;
    assert_eq!(e.ui.store().get_state(e.ch).selected_prompts, ["beta"]);
    let card = last_edit(&e, 600);
    assert_eq!(
        field(edit_embed(&card), "prompt ในชุด"),
        Some("1/2 ไฟล์ (เลือกเอง)")
    );
    let reply = last_edit(&e, 601);
    assert!(
        reply
            .content
            .unwrap()
            .contains("✅ จะรัน 1/2 prompt: `beta`")
    );
}

#[tokio::test]
async fn select_all_clears_the_selection() {
    let e = env_with(&["alpha", "beta"], false);
    e.ui.store().set_selected_prompts(e.ch, &["beta".into()]);
    let id = select(&e.ui.picker(e.ch, Some(600), 0), "pick")
        .unwrap()
        .custom_id
        .clone();
    click(&e, &id, &["__all__", "beta"], 601).await;
    assert!(e.ui.store().get_state(e.ch).selected_prompts.is_empty());
    assert!(
        last_edit(&e, 601)
            .content
            .unwrap()
            .contains("✅ จะรันทุก prompt (2 ไฟล์)")
    );
}

#[tokio::test]
async fn picker_pages_past_25_options_and_keeps_other_pages_selection() {
    let names: Vec<String> = (0..30).map(|i| format!("p{i:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let e = env_with(&refs, false);
    let first = e.ui.picker(e.ch, Some(600), 0);
    assert_eq!(
        select(&first, "pick")
            .unwrap()
            .options
            .as_ref()
            .unwrap()
            .len(),
        25
    );
    assert!(has_button(&first, "ถัดไป"));
    let second = e.ui.picker(e.ch, Some(600), 1);
    let s = select(&second, "pick").unwrap();
    assert_eq!(s.options.as_ref().unwrap().len(), 1 + 30 - 24);
    // Page 0: keep p00 only; page 1: keep p29 only. Each page edits its own stems.
    let id0 = select(&first, "pick").unwrap().custom_id.clone();
    click(&e, &id0, &["p00"], 601).await;
    click(&e, &s.custom_id.clone(), &["p29"], 601).await;
    assert_eq!(
        e.ui.store().get_state(e.ch).selected_prompts,
        ["p00", "p29"]
    );
}

// ── `!eval` commands ──────────────────────────────────────────────

#[test]
fn bare_command_posts_the_card() {
    let e = env();
    for args in ["", "status"] {
        match e.ui.command(e.ch, args) {
            Reply::Card(card) => assert_eq!(
                embed_of(&card).title.as_deref(),
                Some("🧪 Prompt eval suite")
            ),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn command_sets_the_target_and_rejects_an_unknown_backend() {
    let e = env();
    let ok = text_of(e.ui.command(e.ch, "target claude"));
    assert!(ok.starts_with("🧪 ตัวทดสอบ `claude`"), "{ok}");
    assert_eq!(e.ui.store().get_state(e.ch).target, "claude");
    assert!(text_of(e.ui.command(e.ch, "target nope")).contains("ไม่รู้จัก"));
    assert!(text_of(e.ui.command(e.ch, "judge")).starts_with("ใช้: `!eval judge <value>`"));
}

#[test]
fn setters_and_usage_reply_in_english_when_pinned_en() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let e = env();
    let judge = text_of(e.ui.command(e.ch, "judge claude"));
    assert!(judge.contains("· judge `claude`"), "{judge}");
    assert_eq!(e.ui.store().get_state(e.ch).judge, "claude");
    for (args, want) in [
        (
            "judge",
            "Usage: `!eval judge <value>` — backend that judges/scores:",
        ),
        ("model", "Usage: `!eval model <value>` — judge model:"),
        ("effort", "Usage: `!eval effort <value>` — judge effort:"),
        ("model nope", "❓ Unknown `nope` — pick from:"),
        ("effort nope", "❓ Unknown `nope` — pick from:"),
        ("stop", "No eval is running in this thread"),
        ("bogus", "Usage: `!eval` (card)"),
    ] {
        let reply = text_of(e.ui.command(e.ch, args));
        assert!(reply.starts_with(want), "{args}: {reply}");
    }
}

#[test]
fn stop_with_nothing_running_says_so() {
    let e = env();
    assert_eq!(text_of(e.ui.command(e.ch, "stop")), "ไม่มี eval รันอยู่ในเธรดนี้");
}

#[test]
fn start_and_calibrate_commands_start_runs() {
    let e = env();
    assert!(matches!(e.ui.command(e.ch, "start"), Reply::Start(m) if m == pe::MODE_SUITE));
    assert!(
        matches!(e.ui.command(e.ch, "calibrate"), Reply::Start(m) if m == pe::MODE_CALIBRATION)
    );
    assert!(text_of(e.ui.command(e.ch, "bogus")).starts_with("ใช้: `!eval` (การ์ด)"));
}

#[test]
fn promote_installs_a_reference_or_reports_the_refusal() {
    let e = env();
    let run_dir = e.tmp.path().join("eval-runs").join("alpha-2026091101");
    std::fs::create_dir_all(&run_dir).unwrap();
    std::fs::write(run_dir.join("index.html"), "<html>built</html>").unwrap();
    let ok = text_of(e.ui.command(e.ch, &format!("promote {}", run_dir.display())));
    assert!(ok.contains("reference build"), "{ok}");
    assert!(bot::prompt_eval::suite::has_reference(
        &e.suite().join("alpha.md")
    ));
    let nope = e.tmp.path().join("nope");
    assert!(text_of(e.ui.command(e.ch, &format!("promote {}", nope.display()))).starts_with("❌"));
    assert!(text_of(e.ui.command(e.ch, "promote")).starts_with("ใช้: `!eval promote"));
}

fn arms(e: &Env) -> Value {
    serde_json::to_value(&e.ui.store().get_state(e.ch).arms).unwrap()
}

#[test]
fn arm_command_sets_upserts_in_place_lists_deletes_and_clears() {
    let e = env();
    assert!(text_of(e.ui.command(e.ch, "arm")).starts_with("ยังไม่มี arm"));
    assert!(text_of(e.ui.command(e.ch, "arm fast target=claude")).starts_with("🧪 มี 1 arm"));
    e.ui.command(e.ch, "arm deep target=agy");
    e.ui.command(e.ch, "arm fast judge=agy");
    assert_eq!(
        arms(&e),
        json!([{"name": "fast", "judge": "agy"}, {"name": "deep", "target": "agy"}])
    );
    assert!(text_of(e.ui.command(e.ch, "arm")).contains("**fast** — judge=agy"));
    assert_eq!(
        text_of(e.ui.command(e.ch, "arm fast del")),
        "🗑 ลบ arm `fast` แล้ว"
    );
    assert_eq!(
        text_of(e.ui.command(e.ch, "arm ghost del")),
        "❓ ไม่มี arm `ghost`"
    );
    assert_eq!(arms(&e), json!([{"name": "deep", "target": "agy"}]));
    assert!(text_of(e.ui.command(e.ch, "arm clear")).starts_with("🗑 ล้าง arm แล้ว"));
    assert_eq!(arms(&e), json!([]));
}

#[test]
fn arm_command_rejects_an_unknown_backend_a_bad_token_and_a_foreign_model() {
    let e = env();
    assert!(text_of(e.ui.command(e.ch, "arm fast target=nope")).contains("ไม่รู้จัก"));
    assert!(text_of(e.ui.command(e.ch, "arm fast colour=red")).contains("ไม่รู้จัก `colour=red`"));
    // A claude model id under an agy judge is not offered there.
    assert!(text_of(e.ui.command(e.ch, "arm fast judge=agy model=opus")).starts_with("❓"));
    assert_eq!(arms(&e), json!([]));
}

// ── Dashboard ─────────────────────────────────────────────────────

#[tokio::test]
async fn dashboard_button_opens_the_same_card() {
    let e = env();
    match ui::dashboard_button() {
        Component::Button(b) => assert_eq!(b.custom_id.as_deref(), Some(ui::OPEN_ID)),
        other => panic!("{other:?}"),
    }
    click(&e, ui::OPEN_ID, &[], 700).await;
    let sent = e.discord.lock().sent.clone();
    assert_eq!(
        embed_of(&sent.last().unwrap().1).title.as_deref(),
        Some("🧪 Prompt eval suite")
    );
}

// ── Render helpers ────────────────────────────────────────────────

fn active(prompts: &[&str], results: Vec<Value>, current: &str, phase: &str) -> Active {
    Active {
        prompts: prompts.iter().map(|p| p.to_string()).collect(),
        results,
        prompt: Some(current.into()),
        phase: Some(phase.into()),
        total: prompts.len(),
        ..Default::default()
    }
}

#[test]
fn summary_embed_flags_a_tampering_judge() {
    let embed = embeds::summary_embed(&[json!({
        "prompt": "alpha", "score": null, "status": pe::STATUS_JUDGE_TAMPERED,
        "tampered_paths": ["judge_note.txt"], "stats": {}
    })]);
    assert!(
        embed
            .fields
            .iter()
            .any(|f| f.name.contains("alpha") && f.value.contains("ทิ้งคะแนน"))
    );
}

#[test]
fn summary_embed_says_the_scale_is_per_prompt() {
    let embed = embeds::summary_embed(&[
        json!({"prompt": "a", "score": 80, "status": "ok", "stats": {}}),
        json!({"prompt": "b", "score": 90, "status": "ok", "stats": {}}),
    ]);
    let d = embed.description.unwrap();
    assert!(
        d.contains("เต็ม 100 ต่อ 1 prompt") && d.contains("85.0"),
        "{d}"
    );
}

#[test]
fn a_long_result_table_splits_over_fields_and_loses_no_row() {
    let results: Vec<Value> = (0..60)
        .map(|i| json!({"prompt": format!("prompt-{i:02}-long-name"), "score": 50, "status": "ok", "stats": {}}))
        .collect();
    let embed = embeds::summary_embed(&results);
    let parts: Vec<&str> = embed
        .fields
        .iter()
        .filter(|f| f.name.starts_with("ผล"))
        .map(|f| f.value.as_str())
        .collect();
    assert!(parts.len() > 1);
    assert!(
        parts
            .iter()
            .all(|v| v.chars().count() <= 1024 && v.starts_with("```"))
    );
    for i in 0..60 {
        let name = format!("prompt-{i:02}-long-name");
        assert!(parts.iter().any(|v| v.contains(&name)), "{name} lost");
    }
}

#[test]
fn progress_embed_names_the_phase_and_folder() {
    let state = pe::EvalState::default();
    let payload = json!({"event": "judge", "index": 2, "total": 3, "prompt": "kanban", "run_dir": "C:/runs/x"});
    let embed = progress_embed(&payload, &state, "", None, None, None);
    let values = embed_text(&embed);
    assert!(values.contains("2/3") && values.contains("kanban") && values.contains("C:/runs/x"));
    assert_eq!(embed.title.as_deref(), Some("🧪 Prompt eval — กำลังรัน"));
}

#[test]
fn progress_embed_shows_the_arm_and_its_backends() {
    let state = pe::EvalState {
        target: "claude".into(),
        ..Default::default()
    };
    let mut run = active(&["a"], vec![], "a", "task");
    run.arm = Some("fast".into());
    let embed = progress_embed(
        &json!({"event": "task", "index": 1, "total": 1, "prompt": "a"}),
        &state,
        "",
        Some(&run),
        Some(1.0),
        None,
    );
    let arm = field(&embed, "arm").unwrap();
    assert!(arm.contains("fast") && arm.contains("claude"), "{arm}");
}

#[test]
fn prompt_list_marks_done_current_and_pending() {
    let run = active(
        &["alpha", "beta", "gamma", "delta"],
        vec![
            json!({"status": "ok", "score": 88}),
            json!({"status": "error", "score": null}),
        ],
        "gamma",
        "task",
    );
    let lines = prompt_list_lines(&run);
    assert_eq!(lines[0], "1. ✅ `alpha` — 88/100");
    assert_eq!(lines[1], "2. ❌ `beta` — error");
    assert_eq!(lines[2], "3. 🔄 `gamma` — ⏳ กำลังทำงานตาม prompt");
    assert_eq!(lines[3], "4. ⏳ `delta`");
}

#[test]
fn long_prompt_list_keeps_the_running_prompt_and_whole_lines() {
    let names: Vec<String> = (0..60)
        .map(|i| format!("prompt-{i:02}-{}", "n".repeat(30)))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let run = active(
        &refs,
        vec![json!({"status": "ok", "score": 80}); 30],
        &names[30],
        "task",
    );
    let payload = json!({"event": "task", "index": 31, "total": 60, "prompt": names[30]});
    let embed = progress_embed(
        &payload,
        &pe::EvalState::default(),
        "",
        Some(&run),
        Some(5.0),
        None,
    );
    let value = field(&embed, "รายการ prompt").unwrap();
    assert!(value.chars().count() <= 1024);
    let lines: Vec<&str> = value.split('\n').collect();
    let before: usize = lines[0]
        .strip_prefix("…ก่อนหน้า ")
        .unwrap()
        .strip_suffix(" ข้อ")
        .unwrap()
        .parse()
        .unwrap();
    let after: usize = lines
        .last()
        .unwrap()
        .strip_prefix("…อีก ")
        .unwrap()
        .strip_suffix(" ข้อ")
        .unwrap()
        .parse()
        .unwrap();
    let shown = &lines[1..lines.len() - 1];
    assert!(shown.iter().any(|l| l.starts_with("31. 🔄 `prompt-30-")));
    assert_eq!(before + shown.len() + after, 60);
    assert!(shown[0].starts_with(&format!("{}. ", before + 1)));
}

#[test]
fn live_stats_show_dash_without_a_job_and_read_a_claude_stdout() {
    assert_eq!(live_token_stats(None), "—");
    assert_eq!(live_token_stats(Some(&Active::default())), "—");
    let dir = tempfile::tempdir().unwrap();
    let (stdout, _) = bot::session::job_io_paths(dir.path(), "jc");
    let line = json!({"type": "assistant", "message": {"id": "m1", "usage": {
        "input_tokens": 500, "cache_read_input_tokens": 75000, "output_tokens": 25200}}});
    std::fs::write(&stdout, format!("{line}\n")).unwrap();
    let run = Active {
        job_id: Some("jc".into()),
        session_dir: Some(dir.path().display().to_string()),
        backend: Some("claude".into()),
        ..Default::default()
    };
    assert_eq!(live_token_stats(Some(&run)), "↑75.5k ↓25.2k");
}

#[test]
fn progress_embed_with_a_run_adds_the_prompt_list_and_elapsed_footer() {
    let run = active(
        &["alpha", "beta"],
        vec![json!({"status": "ok", "score": 90})],
        "beta",
        "task",
    );
    let payload = json!({"event": "task", "index": 2, "total": 2, "prompt": "beta"});
    let embed = progress_embed(
        &payload,
        &pe::EvalState::default(),
        "",
        Some(&run),
        Some(75.0),
        None,
    );
    let list = field(&embed, "รายการ prompt").unwrap();
    assert!(list.contains("1. ✅ `alpha`") && list.contains("2. 🔄 `beta`"));
    assert_eq!(field(&embed, "token / tok-per-sec"), Some("—"));
    assert!(embed.footer.unwrap().text.contains("1m 15s"));
}

fn job_run(prompts: &[&str]) -> Active {
    let mut run = active(prompts, vec![], prompts[0], "task");
    run.job_id = Some("jx".into());
    run.session_dir = Some("S".into());
    run.backend = Some("claude".into());
    run
}

#[test]
fn progress_embed_renders_like_the_job_heartbeat_card() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let activity = Activity {
        lines: ["🔧 Read a.py", "🧠 plan", "💬 done", "🔧 Edit b.py"]
            .map(String::from)
            .to_vec(),
        tool_count: 2,
        file_count: 1,
        usage: None,
    };
    let payload = json!({"event": "task", "index": 1, "total": 1, "prompt": "alpha"});
    let embed = progress_embed(
        &payload,
        &pe::EvalState::default(),
        "",
        Some(&job_run(&["alpha"])),
        Some(75.0),
        Some(&activity),
    );
    assert_eq!(
        embed.description.as_deref(),
        Some("```\n1. 🔧 Read a.py\n2. 🧠 plan\n3. 💬 done\n4. 🔧 Edit b.py\n```")
    );
    assert!(embed.title.as_deref().unwrap().contains("Prompt eval"));
    assert!(embed.footer.as_ref().unwrap().text.contains("1m 15s"));
    assert_eq!(embed.fields[0].name, "Progress");
    // The job card's field (counts, live elapsed) follows the eval fields.
    let job = embed.fields.last().unwrap();
    assert_eq!(job.name, "⏳ Job jx");
    assert_eq!(
        job.value,
        "⏱️ 1m15s

🛠️ 2 · 📝 1"
    );
}

#[test]
fn progress_embed_over_budget_drops_whole_oldest_lines() {
    let lines: Vec<String> = (0..30)
        .map(|i| format!("line{i} {}", "x".repeat(250)))
        .collect();
    let activity = Activity {
        lines,
        tool_count: 1,
        file_count: 0,
        usage: None,
    };
    let names: Vec<String> = (0..20)
        .map(|i| format!("prompt-{i}-{}", "n".repeat(60)))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let payload = json!({"event": "task", "index": 1, "total": 20, "prompt": "p0", "run_dir": format!("C:/{}", "r".repeat(900))});
    let embed = progress_embed(
        &payload,
        &pe::EvalState::default(),
        "",
        Some(&job_run(&refs)),
        Some(5.0),
        Some(&activity),
    );
    assert!(twilight_validate::embed::chars(&embed) <= 6000);
    let description = embed.description.clone().unwrap();
    let body: Vec<&str> = description
        .strip_prefix("```\n")
        .unwrap()
        .strip_suffix("\n```")
        .unwrap()
        .split('\n')
        .collect();
    assert_eq!(body[0], "…");
    assert!(
        body[1..]
            .iter()
            .all(|l| l.contains(". line") && l.ends_with(&"x".repeat(250)))
    );
    assert!(body.last().unwrap().starts_with("30. line29 "));
}

// ── Calibration surfaces ──────────────────────────────────────────

fn add_reference(suite: &Path, stem: &str) {
    let dir = suite
        .join(bot::prompt_eval::suite::REFERENCE_DIR_NAME)
        .join(stem);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<html>solved</html>").unwrap();
}

#[test]
fn calibrate_is_disabled_until_a_reference_exists_and_the_card_states_coverage() {
    let e = env();
    assert!(button(&e.ui.card(e.ch), "สอบเทียบ").disabled);
    add_reference(&e.suite(), "alpha");
    let card = e.ui.card(e.ch);
    assert!(!button(&card, "สอบเทียบ").disabled);
    assert!(
        field(embed_of(&card), "reference build")
            .unwrap()
            .starts_with("1/1")
    );
}

#[test]
fn calibration_embed_blames_the_scorer_or_says_it_is_sane() {
    let drifted = embeds::calibration_embed(
        &[
            json!({"prompt": "a", "score": 40, "status": "ok", "calibration_ok": false, "verdict": "meh"}),
        ],
        &[],
        70,
    );
    assert!(drifted.description.unwrap().contains("สงสัยที่เกณฑ์หรือตัวตรวจ"));
    let sane = embeds::calibration_embed(
        &[json!({"prompt": "a", "score": 90, "status": "ok", "calibration_ok": true})],
        &["b".into()],
        70,
    );
    assert!(sane.description.unwrap().contains("ตัวตรวจยังเชื่อถือได้"));
    let skipped = sane
        .fields
        .iter()
        .find(|f| f.name == "ข้ามไป (ยังไม่มี reference)")
        .unwrap();
    assert!(skipped.value.contains("`b`"));
}

#[test]
fn calibration_progress_card_names_no_target() {
    let payload = json!({"event": "calibrate", "index": 1, "total": 1, "prompt": "a"});
    let embed = progress_embed(
        &payload,
        &pe::EvalState::default(),
        pe::MODE_CALIBRATION,
        None,
        None,
        None,
    );
    assert!(embed.title.unwrap().contains("สอบเทียบ"));
    assert_eq!(
        embed
            .fields
            .iter()
            .find(|f| f.name == "ตัวทดสอบ")
            .unwrap()
            .value,
        "`reference build`"
    );
}

#[test]
fn comparison_embed_lists_arms_means_and_delta() {
    let arms = [
        ArmOutcome {
            name: "fast".into(),
            error: None,
            results: vec![json!({"prompt": "p1", "score": 80})],
        },
        ArmOutcome {
            name: "deep".into(),
            error: None,
            results: vec![json!({"prompt": "p1", "score": 90})],
        },
    ];
    let text = embed_text(&embeds::comparison_embed(&arms));
    for needle in ["fast", "deep", "80.0", "90.0", "improved 1"] {
        assert!(text.contains(needle), "{needle} in {text}");
    }
}

// ── The run driver ────────────────────────────────────────────────

fn sent(e: &Env) -> Vec<(u64, Message)> {
    e.discord.lock().sent.clone()
}

/// The id of the first message sent to the thread (the progress card).
fn first_id() -> u64 {
    1001
}

#[tokio::test]
async fn a_suite_run_finalizes_the_progress_card_in_place() {
    let e = env();
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    e.ui.queue().drain(Some(Duration::from_secs(2))).await;
    let messages = sent(&e);
    assert_eq!(messages.len(), 1, "one message: the progress card");
    assert_eq!(
        embed_of(&messages[0].1).title.as_deref(),
        Some("🧪 Prompt eval — กำลังเริ่ม")
    );
    let last = last_edit(&e, first_id());
    assert_eq!(
        edit_embed(&last).title.as_deref(),
        Some("🧪 Prompt eval — สรุป")
    );
    assert!(!run::is_running(e.ch));
}

#[tokio::test]
async fn a_run_error_ends_in_the_summary_with_its_reason_not_a_frozen_card() {
    let e = env_with(&["alpha"], true);
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    let last = last_edit(&e, first_id());
    let summary = edit_embed(&last);
    assert_eq!(summary.title.as_deref(), Some("🧪 Prompt eval — สรุป"));
    assert!(
        field(summary, "❌ alpha").unwrap().contains("disk full"),
        "{summary:?}"
    );
    assert!(!run::is_running(e.ch));
}

#[tokio::test]
async fn multi_arm_shows_each_arm_and_ends_with_the_comparison() {
    let e = env();
    e.ui.command(e.ch, "arm fast target=claude");
    e.ui.command(e.ch, "arm deep target=agy");
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    e.ui.queue().drain(Some(Duration::from_secs(2))).await;
    let edits: Vec<Edit> = e
        .discord
        .lock()
        .edits
        .iter()
        .filter(|(id, _)| *id == first_id())
        .map(|(_, x)| x.clone())
        .collect();
    let arm_fields: Vec<String> = edits
        .iter()
        .filter_map(|x| {
            x.embeds
                .as_ref()?
                .first()?
                .fields
                .iter()
                .find(|f| f.name == "arm")
                .map(|f| f.value.clone())
        })
        .collect();
    assert!(
        arm_fields
            .iter()
            .any(|v| v.contains("fast") && v.contains("claude")),
        "{arm_fields:?}"
    );
    assert!(
        arm_fields
            .iter()
            .any(|v| v.contains("deep") && v.contains("agy")),
        "{arm_fields:?}"
    );
    let last = edits.last().unwrap();
    assert_eq!(
        edit_embed(last).title.as_deref(),
        Some("🧪 Prompt eval — เทียบหลาย arm")
    );
}

#[tokio::test]
async fn the_main_card_is_repainted_with_start_enabled_after_the_run() {
    let e = env();
    let card = MessageRef {
        channel: e.channel(),
        message: Id::new(42),
    };
    e.ui.clone()
        .drive(e.channel(), pe::MODE_SUITE, Some(card))
        .await;
    let repaint = last_edit(&e, 42);
    let start = leaves(repaint.components.as_ref().unwrap())
        .into_iter()
        .find_map(|c| match c {
            Component::Button(b) if b.label.as_deref() == Some("เริ่มรันชุดทดสอบ") => {
                Some(b.disabled)
            }
            _ => None,
        });
    assert_eq!(start, Some(false));
}

#[tokio::test]
async fn a_second_start_while_running_says_busy() {
    let e = env();
    assert!(run::claim(e.ch, pe::MODE_SUITE, vec![], None));
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    assert_eq!(e.discord.lock().sent_contents(), [run::busy()]);
    run::release(e.ch);
    let _ = &e.host;
}

#[tokio::test]
async fn a_missing_suite_dir_is_reported_and_no_progress_card_is_posted() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env();
    std::fs::remove_dir_all(e.suite()).unwrap();
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    let contents = e.discord.lock().sent_contents();
    assert_eq!(contents.len(), 1, "{contents:?}");
    assert!(
        contents[0].starts_with("❌ ไม่พบโฟลเดอร์ prompt suite"),
        "{contents:?}"
    );
    assert!(sent(&e)[0].1.embeds.is_empty());
    assert!(!run::is_running(e.ch));
}

#[tokio::test]
async fn an_empty_suite_dir_is_reported_the_same_way() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env_with(&[], false);
    e.ui.clone()
        .drive(e.channel(), pe::MODE_CALIBRATION, None)
        .await;
    let contents = e.discord.lock().sent_contents();
    assert_eq!(contents.len(), 1, "{contents:?}");
    assert!(contents[0].starts_with("❌ ไม่มีไฟล์ `.md`"), "{contents:?}");
}

#[tokio::test]
async fn a_progress_card_that_cannot_be_sent_skips_the_run() {
    let e = env();
    e.discord.lock().send_fail_after = Some((0, fake::transport("discord down")));
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    e.ui.queue().drain(Some(Duration::from_secs(2))).await;
    {
        let state = e.discord.lock();
        assert!(state.sent.is_empty() && state.edits.is_empty());
    }
    assert!(!run::is_running(e.ch), "the run was never claimed");
    assert!(e.ui.store().runs().is_empty(), "no prompt ran");
}

#[tokio::test]
async fn a_host_panic_ends_the_card_with_the_reason_and_frees_the_channel() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env_opts(&["alpha"], false, |h| h.panic_prepare = true, false);
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    let last = last_edit(&e, first_id());
    let content = last.content.unwrap();
    assert!(content.starts_with("❌ eval หยุดกลางทาง"), "{content}");
    assert_eq!(
        last.embeds,
        Some(Vec::new()),
        "the frozen progress embed is cleared"
    );
    assert!(!run::is_running(e.ch), "the claim is released");
}

#[tokio::test]
async fn calibration_ends_the_progress_card_in_the_calibration_report() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env_opts(&["alpha"], false, |h| h.judge_score = 95, false);
    add_reference(&e.suite(), "alpha");
    e.ui.clone()
        .drive(e.channel(), pe::MODE_CALIBRATION, None)
        .await;
    e.ui.queue().drain(Some(Duration::from_secs(2))).await;
    let messages = sent(&e);
    assert_eq!(messages.len(), 1, "one message: the progress card");
    assert_eq!(
        embed_of(&messages[0].1).title.as_deref(),
        Some("🎯 Prompt eval — กำลังสอบเทียบ")
    );
    let last = last_edit(&e, first_id());
    let report = edit_embed(&last);
    assert_eq!(
        report.title.as_deref(),
        Some("🎯 Prompt eval — สอบเทียบเกณฑ์")
    );
    assert!(
        report
            .description
            .as_deref()
            .unwrap()
            .contains("ตัวตรวจยังเชื่อถือได้"),
        "{report:?}"
    );
    assert_eq!(last.content.as_deref(), Some(""));
    assert!(!run::is_running(e.ch));
}

#[tokio::test]
async fn calibration_with_no_reference_build_ends_in_the_error_text() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env();
    e.ui.clone()
        .drive(e.channel(), pe::MODE_CALIBRATION, None)
        .await;
    let last = last_edit(&e, first_id());
    assert!(
        last.content
            .as_deref()
            .unwrap()
            .starts_with("❌ ยังไม่มี reference build"),
        "{last:?}"
    );
    assert_eq!(last.embeds, Some(Vec::new()));
    assert!(!run::is_running(e.ch));
}

#[tokio::test]
async fn a_live_claude_stream_shows_its_tool_calls_on_the_progress_card() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let line = format!(
        "{}\n",
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Read", "input": {"file_path": "spec.md"}}]}})
    );
    let e = env_opts(&["alpha"], false, |h| h.task_stdout = Some(line), false);
    e.ui.store().set_target(e.ch, "claude").unwrap();
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    let live: Vec<String> = e
        .discord
        .lock()
        .edits
        .iter()
        .filter(|(id, _)| *id == first_id())
        .filter_map(|(_, x)| x.embeds.as_ref()?.first()?.description.clone())
        .collect();
    assert!(
        live.iter().any(|d| d.contains("Read")),
        "no tick showed the tool call: {live:?}"
    );
}

#[tokio::test]
async fn a_run_where_everything_scores_zero_posts_a_self_repair_card() {
    let e = env_opts(&["alpha"], false, |h| h.judge_score = 0, true);
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    let messages = sent(&e);
    assert_eq!(messages.len(), 2, "progress card + repair card");
    let repair = &messages[1].1;
    let id = leaves(&repair.components)
        .into_iter()
        .find_map(|c| match c {
            Component::Button(b) => b.custom_id.clone(),
            _ => None,
        })
        .unwrap();
    let packet_id = id.rsplit(':').next().unwrap().to_owned();
    let packet = e
        .cards
        .as_ref()
        .unwrap()
        .with_conn(|c| bot::self_repair::load(c, &packet_id))
        .expect("the packet was saved");
    assert_eq!(packet.kind, "eval_zero");
    assert!(packet.error_line.contains("alpha"), "{}", packet.error_line);
}

#[tokio::test]
async fn a_scored_run_posts_no_self_repair_card() {
    let e = env_opts(&["alpha"], false, |_| {}, true);
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    assert_eq!(sent(&e).len(), 1, "only the progress card");
}

#[tokio::test]
async fn a_repair_packet_that_cannot_be_saved_posts_no_card() {
    let e = env_opts(&["alpha"], false, |h| h.judge_score = 0, true);
    e.cards
        .as_ref()
        .unwrap()
        .with_conn(|c| c.execute("DROP TABLE repair_packets", []))
        .unwrap();
    e.ui.clone().drive(e.channel(), pe::MODE_SUITE, None).await;
    assert_eq!(sent(&e).len(), 1, "the failed save is logged, no card");
    let last = last_edit(&e, first_id());
    assert_eq!(
        edit_embed(&last).title.as_deref(),
        Some("🧪 Prompt eval — สรุป")
    );
}

/// Golden pin of the eval card and picker before and after the `crate::components` swap
/// (ROADMAP §5.8).
#[test]
fn pin_the_eval_card_and_picker_components() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let e = env();
    let both = (
        e.ui.card(e.ch).components,
        e.ui.picker(e.ch, Some(600), 0).components,
    );
    crate::components::pin("prompt_eval", &both, &[&e.tmp.path().display().to_string()]);
}
