//! Self-repair: the skill's catalog and the bot's automatic evidence card (including the loop-trip case).
//! Doc: docs/self-repair.md.

use crate::fake;

use std::sync::Arc;

use bot::cards::Cards;
use bot::out::MessageRef;
use bot::out::edit_queue::EditQueue;
use bot::repetition::{Finding, LoopKind};
use bot::router::{Click, Router, Turn};
use bot::self_repair::{
    self, AUTO_PATTERNS, Evidence, LAYERS, Packet, SKILL, TAIL_MAX_CHARS, Tripped, Trips,
};
use bot::watch::{Condition, Trip};
use fake::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 42;

fn trip(condition: Condition, held: f64, run: f64) -> Trip {
    Trip {
        condition,
        held_s: held,
        limit_s: held,
        run_s: run,
        finding: None,
        tool: None,
    }
}

fn packet(kind: &str, evidence: Evidence) -> Packet {
    self_repair::build_packet(kind, evidence)
}

fn on_channel_7() -> Evidence {
    Evidence {
        channel_id: Some(7),
        ..Evidence::default()
    }
}

fn job1() -> Evidence {
    Evidence {
        job_id: Some("job1".to_owned()),
        backend: Some("claude".to_owned()),
        ..on_channel_7()
    }
}

// ---- the catalog (the TODO's review pass, as a check) ----

/// `(id, title, rest)` of every `### P<n> · title — rest` heading.
fn patterns() -> Vec<(String, String, String)> {
    SKILL
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("### P")?;
            let (num, rest) = rest.split_once(" · ")?;
            num.parse::<u32>().ok()?;
            let (title, rest) = rest.split_once(" — ")?;
            Some((format!("P{num}"), title.to_owned(), rest.to_owned()))
        })
        .collect()
}

#[test]
fn every_pattern_names_a_valid_layer() {
    let patterns = patterns();
    assert!(patterns.len() >= 6, "{} patterns", patterns.len());
    for (id, _title, rest) in patterns {
        let layers: Vec<&str> = rest.split("**").skip(1).step_by(2).collect();
        assert!(
            !layers.is_empty() && layers.iter().all(|l| LAYERS.contains(l)),
            "{id}: {rest}"
        );
    }
}

/// O.M7b (ROADMAP §Repair turns): a repair turn on an orchestrator thread delegates the code
/// fix to a coder with a brief; the skill says how, in the repair step itself.
#[test]
fn the_repair_step_delegates_the_fix_to_a_coder_brief_on_an_orchestrator_turn() {
    let step = SKILL
        .split("\n5. **Repair at the lowest durable layer.**")
        .nth(1)
        .and_then(|rest| rest.split("\n6. ").next())
        .expect("step 5");
    for clause in [
        "orchestrator",
        "agent {agent: \"coder\", cwd: \"<worktree>\", brief: {work_item",
        "acceptance",
        "reviewer",
    ] {
        assert!(step.contains(clause), "{clause} missing: {step}");
    }
}

#[test]
fn every_auto_pattern_in_code_exists_in_the_skill() {
    let mut auto: Vec<String> = patterns()
        .into_iter()
        .filter(|(_, _, rest)| rest.contains("auto"))
        .map(|(id, _, _)| id)
        .collect();
    let mut code: Vec<String> = AUTO_PATTERNS.iter().map(|p| p.0.to_owned()).collect();
    auto.sort();
    code.sort();
    assert_eq!(code, auto);
}

// ---- packets ----

#[test]
fn packet_caps_tails_and_scrubs_secrets() {
    let packet = packet(
        "idle_kill",
        Evidence {
            error_line: "No output for 600s".to_owned(),
            stdout_tail: format!(
                "{}\nDEEPSEEK_API_KEY=sk-abcdefghijklmnopqrstuvwxyz0123",
                "x".repeat(50_000)
            ),
            git_status: " M a.py".to_owned(),
            ..job1()
        },
    );
    assert!(packet.stdout_tail.chars().count() <= TAIL_MAX_CHARS);
    assert!(
        !packet
            .stdout_tail
            .contains("sk-abcdefghijklmnopqrstuvwxyz0123")
    );
    assert_eq!(packet.id.len(), 12);
    assert_eq!(packet.kind, "idle_kill");
}

#[test]
fn packet_survives_a_restart() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("bot.db");
    let packet = packet("idle_kill", job1());
    {
        let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
        self_repair::save(&conn, &packet).unwrap();
    }
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    let loaded = self_repair::load(&conn, &packet.id).expect("packet back");
    assert_eq!(loaded.job_id.as_deref(), Some("job1"));
    assert_eq!(loaded, packet);
    assert!(self_repair::load(&conn, "../../etc/passwd").is_none());
}

#[test]
fn classify() {
    let kind = |k: &str, extra: Option<Value>| {
        self_repair::classify(&packet(
            k,
            Evidence {
                extra,
                ..on_channel_7()
            },
        ))
    };
    assert_eq!(kind("idle_kill", None), ("P1", "harness"));
    assert_eq!(
        kind("eval_zero", Some(json!({"artifacts_missing": true}))),
        ("P2", "harness")
    );
    assert_eq!(
        kind("eval_zero", Some(json!({"artifacts_missing": false}))),
        ("P2", "behavior")
    );
    assert_eq!(kind("mystery", None).0, "new");
}

#[test]
fn repair_prompt_carries_the_skill_and_the_packet_in_english() {
    let packet = packet(
        "idle_kill",
        Evidence {
            error_line: "No output for 600s".to_owned(),
            ..job1()
        },
    );
    let prompt = self_repair::repair_prompt(&packet);
    assert!(prompt.contains("The repair loop"), "skill body missing");
    assert!(prompt.contains("No output for 600s") && prompt.contains("P1"));
    assert!(!prompt.starts_with("---"), "frontmatter left in");
    let markdown = self_repair::packet_markdown(&packet);
    assert!(
        !markdown
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c)),
        "{markdown}"
    );
}

// ---- the two automatic detectors ----

#[test]
fn a_watchdog_trip_is_marked_and_popped_once() {
    let trips = Trips::default();
    let tripped = Tripped {
        backend: "claude".to_owned(),
        trip: trip(Condition::Silent, 1800.0, 2000.0),
        stdout_tail: "out".to_owned(),
        stderr_tail: String::new(),
    };
    trips.mark("job1", tripped.clone());
    assert_eq!(trips.pop("job1"), Some(tripped));
    assert_eq!(trips.pop("job1"), None);
}

#[test]
fn trip_card_kind_per_condition() {
    let (kind, line, extra) =
        self_repair::trip_card("Claude", &trip(Condition::Silent, 1800.0, 2000.0)).unwrap();
    assert_eq!((kind, extra), ("idle_kill", None));
    assert!(line.contains("No progress from Claude for 30m"), "{line}");
    let tool = Trip {
        tool: Some("Bash".to_owned()),
        ..trip(Condition::Tool, 3600.0, 4000.0)
    };
    let (kind, line, _) = self_repair::trip_card("Claude", &tool).unwrap();
    assert_eq!(kind, "idle_kill");
    assert!(line.contains("tool Bash"), "{line}");
    assert!(
        self_repair::trip_card("Claude", &trip(Condition::MaxTotal, 43200.0, 43200.0)).is_none()
    );
}

/// A loop trip becomes a self-repair card.
#[test]
fn a_loop_trip_becomes_a_self_repair_card() {
    let looped = Trip {
        condition: Condition::RepeatAnswer,
        held_s: 300.0,
        limit_s: 300.0,
        run_s: 400.0,
        finding: Some(Finding {
            kind: LoopKind::Tool,
            sample: "Read a.py".to_owned(),
            count: 14,
        }),
        tool: None,
    };
    let (kind, line, extra) = self_repair::trip_card("Claude", &looped).unwrap();
    assert_eq!(kind, "repetition");
    assert!(line.contains("Read a.py"), "{line}");
    assert_eq!(
        extra,
        Some(json!({"loop": "tool", "count": 14, "sample": "Read a.py"}))
    );
    let packet = packet(
        kind,
        Evidence {
            error_line: line,
            extra,
            ..on_channel_7()
        },
    );
    assert_eq!(self_repair::classify(&packet), ("P11", "behavior"));
}

#[test]
fn a_trip_packet_carries_the_stashed_tails_and_git_status() {
    let tripped = Tripped {
        backend: "Claude".to_owned(),
        trip: trip(Condition::Silent, 1800.0, 2000.0),
        stdout_tail: "last words".to_owned(),
        stderr_tail: "boom".to_owned(),
    };
    let packet = self_repair::trip_packet(&tripped, "job9", 7, " M a.rs").expect("a card");
    assert_eq!(packet.kind, "idle_kill");
    assert_eq!(packet.job_id.as_deref(), Some("job9"));
    assert_eq!(packet.backend.as_deref(), Some("Claude"));
    assert_eq!(packet.channel_id, Some(7));
    assert_eq!(
        (
            packet.stdout_tail.as_str(),
            packet.stderr_tail.as_str(),
            packet.git_status.as_str()
        ),
        ("last words", "boom", " M a.rs")
    );
    let capped = Tripped {
        trip: trip(Condition::MaxTotal, 43200.0, 43200.0),
        ..tripped
    };
    assert!(self_repair::trip_packet(&capped, "job9", 7, "").is_none());
}

#[test]
fn eval_zero_packet_only_for_real_zeros() {
    let mut results = vec![
        json!({"prompt": "a", "score": 80}),
        json!({"prompt": "b", "score": null, "status": "error"}),
    ];
    assert!(self_repair::eval_zero_packet(7, &results).is_none());
    results.push(
        json!({"prompt": "c", "score": 0, "issues": ["no files produced"],
        "verdict": "empty", "run_dir": "C:/runs/c", "artifacts": []}),
    );
    let packet = self_repair::eval_zero_packet(7, &results).expect("a zero");
    assert_eq!(packet.kind, "eval_zero");
    assert_eq!(packet.error_line, "scored 0: c");
    assert_eq!(packet.stdout_tail, "c: empty no files produced");
    assert_eq!(packet.extra["artifacts_missing"], json!(true));
    assert_eq!(packet.extra["run_dirs"], json!(["C:/runs/c"]));
}

#[test]
fn eval_zero_packet_reads_artifacts_from_stats() {
    // A real eval record keeps the artifact facts under `stats`, not at the top level.
    let empty = json!({"prompt": "a", "score": 0, "run_dir": "r/a",
        "stats": {"artifact_count": 0, "artifacts": []}});
    let packet = self_repair::eval_zero_packet(7, &[empty]).expect("a zero");
    assert_eq!(packet.extra["artifacts_missing"], json!(true));
    let built = json!({"prompt": "b", "score": 0, "run_dir": "r/b",
        "stats": {"artifact_count": 2, "artifacts": [{"path": "index.html"}]}});
    let packet = self_repair::eval_zero_packet(7, &[built]).expect("a zero");
    assert_eq!(packet.extra["artifacts_missing"], json!(false));
}

// ---- the card ----

struct Rig {
    fake: Arc<Fake>,
    queue: EditQueue,
    cards: Arc<Cards>,
    router: Router,
    turns: UnboundedReceiver<Turn>,
    _dir: TempDir,
}

fn rig() -> Rig {
    let dir = TempDir::new().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let cards = Arc::new(Cards::new(conn));
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        queue.clone(),
        cards.clone(),
        Some(Id::new(CHANNEL)),
        Some(Id::new(OWNER)),
        sender,
    );
    Rig {
        _dir: dir,
        fake,
        queue,
        cards,
        router,
        turns,
    }
}

fn button_ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id,
            _ => None,
        })
        .collect()
}

/// Posts the card of `packet` in [`CHANNEL`]; the owner's click on its button.
async fn post(rig: &Rig, packet: &Packet) -> Click {
    let card = self_repair::repair_message(packet);
    let message = rig
        .queue
        .out()
        .send(Id::new(CHANNEL), &card)
        .await
        .expect("send card");
    let sent = rig.fake.lock().sent.last().expect("card sent").1.clone();
    let target = MessageRef {
        channel: Id::new(CHANNEL),
        message,
    };
    Click {
        custom_id: format!("saengharness:repair:run:{}", packet.id),
        user: Some(Id::new(OWNER)),
        channel: Some(Id::new(CHANNEL)),
        parent: None,
        interaction: interaction(Some(target)),
        components: sent.components,
        v2: false,
        values: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn card_button_starts_the_skill_job_owner_only() {
    let mut rig = rig();
    let packet = packet("idle_kill", job1());
    rig.cards
        .with_conn(|conn| self_repair::save(conn, &packet))
        .unwrap();
    let message = self_repair::repair_message(&packet);
    let ids = button_ids(&message.components);
    assert_eq!(ids, [format!("saengharness:repair:run:{}", packet.id)]);
    assert!(ids.iter().all(|id| id.len() <= 100));
    let embed = &message.embeds[0];
    assert!(embed.title.as_deref().unwrap_or_default().contains("P1"));
    let fields: String = embed.fields.iter().map(|f| f.value.as_str()).collect();
    assert!(fields.contains("harness"), "{fields}");

    let click = post(&rig, &packet).await;
    let mut stranger = post(&rig, &packet).await;
    stranger.user = Some(Id::new(999));
    rig.router.click(stranger).await;
    assert!(rig.turns.try_recv().is_err(), "a stranger started a turn");

    rig.router.click(click).await;
    let turn = rig.turns.try_recv().expect("the repair turn");
    assert_eq!(turn.channel, Id::new(7));
    assert!(turn.text.contains("The repair loop"));
    let state = rig.fake.lock();
    let [(_, edit)] = state.edits.as_slice() else {
        panic!("{} edits", state.edits.len());
    };
    let disabled = edit.components.as_ref().expect("buttons edited");
    assert!(
        disabled
            .iter()
            .flat_map(|row| match row {
                Component::ActionRow(row) => row.components.clone(),
                other => vec![other.clone()],
            })
            .any(|c| matches!(c, Component::Button(b) if b.disabled
                && b.custom_id.as_deref().is_some_and(|id| id.starts_with("saengharness:repair:")))),
        "run button still live"
    );
}

#[tokio::test(start_paused = true)]
async fn a_click_on_a_gone_packet_says_so_and_starts_nothing() {
    let mut rig = rig();
    let gone = packet("idle_kill", job1());
    let click = post(&rig, &gone).await;
    rig.router.click(click).await;
    assert!(rig.turns.try_recv().is_err());
    assert_eq!(
        rig.fake.lock().sent_contents().last().map(String::as_str),
        Some(self_repair::gone())
    );
}

#[test]
fn a_repair_prompt_is_a_repair_turn_and_an_owner_message_is_not() {
    let packet = packet("idle_kill", job1());
    assert!(self_repair::is_repair_turn(&self_repair::repair_prompt(
        &packet
    )));
    assert!(!self_repair::is_repair_turn("fix the login bug"));
    assert!(!self_repair::is_repair_turn(""));
}
