//! `set_sub_agent_models` (docs/orchestrator.md#sub-agent-models): the capability ceiling
//! `options()`, the orchestrator-only tool, proposal and owner-payload validation, the Gate round
//! trip with a test decision writer, the `sub_agents.json` store and the per-turn prompt section.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::approval::{self as proto, Decision, DecisionKind, Request};
use harness::approval;
use harness::tools::agents::{Profile, parse_profiles};
use harness::tools::sub_agent_models::{
    self as sam, Ceiling, Choice, Pick, SET_SUB_AGENT_MODELS, Store,
};
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

fn offered() -> BTreeMap<String, Profile> {
    parse_profiles(Some(
        r#"{
        "cc": {"model": "opus", "provider": "cc", "display": "Opus 5.5", "tier": 3, "efforts": ["low", "medium", "high", "xhigh", "max"]},
        "cc_sonnet": {"model": "sonnet", "provider": "cc", "display": "Sonnet 5.5", "tier": 2, "efforts": ["low", "medium", "high"]},
        "cc_fable": {"model": "fable", "provider": "cc", "tier": 4, "efforts": ["low", "high"]},
        "cc_twin": {"model": "opus-b", "provider": "cc", "tier": 3, "efforts": ["low"]},
        "cc_loose": {"model": "x", "provider": "cc", "efforts": ["low"]},
        "ds": {"model": "ds", "provider": "deepseek", "tier": 1, "efforts": []},
        "ds_pro": {"model": "dsp", "provider": "deepseek", "tier": 2, "efforts": []},
        "agy": {"model": "flash", "provider": "agy", "tier": 1, "efforts": ["low", "high"]},
        "agy_neon": {"model": "neon", "provider": "agy", "tier": 4, "efforts": ["low", "medium", "high"]},
        "llama": {"model": "l", "provider": "llamacpp", "efforts": []}
    }"#,
    ))
}

fn choice(profile: &str, efforts: &[Option<&str>]) -> Choice {
    Choice {
        profile: profile.into(),
        efforts: efforts.iter().map(|e| e.map(String::from)).collect(),
    }
}

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.join("repo"),
        session_dir: root.join("s"),
        read_allow: vec![root.join("s")],
        read_allow_all: false,
    }
}

fn ceiling() -> Ceiling {
    Ceiling::new("cc", Some("medium"), offered())
}

// ── options(): the ceiling ─────────────────────────────────────────────────

#[test]
fn sub_agent_models_options_lock_the_provider_and_cap_tier_and_effort() {
    let o = sam::options("cc", Some("medium"), &offered());
    // Same provider only; tier <= 3 (cc_twin equal is in, cc_fable 4 out); untiered cc_loose out.
    assert_eq!(
        o,
        vec![
            choice("cc", &[Some("low"), Some("medium")]),
            choice("cc_sonnet", &[Some("low"), Some("medium")]),
            choice("cc_twin", &[Some("low")]),
        ]
    );
    assert_eq!(sam::count(&o), 5);
}

#[test]
fn sub_agent_models_options_an_untiered_parent_leaves_only_itself() {
    let o = sam::options("cc_loose", Some("low"), &offered());
    assert_eq!(o, vec![choice("cc_loose", &[Some("low")])]);
    assert!(Ceiling::new("cc_loose", Some("low"), offered()).bypass());
}

#[test]
fn sub_agent_models_options_without_a_parent_effort_give_none_only() {
    let o = sam::options("cc", None, &offered());
    assert_eq!(
        o,
        vec![
            choice("cc", &[None]),
            choice("cc_sonnet", &[None]),
            choice("cc_twin", &[None]),
        ]
    );
    // An unknown effort has no rank: the same as none.
    assert_eq!(sam::options("cc", Some("turbo"), &offered()), o);
}

#[test]
fn sub_agent_models_options_an_empty_effort_list_gives_none() {
    let o = sam::options("ds_pro", Some("high"), &offered());
    assert_eq!(o, vec![choice("ds", &[None]), choice("ds_pro", &[None])]);
}

#[test]
fn sub_agent_models_options_rank_an_agy_subset_ladder_by_the_global_order() {
    // agy offers low, high (no medium): high ranks above medium and is cut.
    let o = sam::options("agy_neon", Some("medium"), &offered());
    assert_eq!(
        o,
        vec![
            choice("agy", &[Some("low")]),
            choice("agy_neon", &[Some("low"), Some("medium")]),
        ]
    );
}

#[test]
fn sub_agent_models_options_one_option_or_a_missing_parent_is_bypass() {
    assert_eq!(
        sam::count(&sam::options("llama", Some("high"), &offered())),
        1
    );
    assert!(Ceiling::new("llama", Some("high"), offered()).bypass());
    assert!(sam::options("ghost", Some("high"), &offered()).is_empty());
    assert!(Ceiling::new("ghost", Some("high"), offered()).bypass());
    assert!(Ceiling::new("", Some("high"), offered()).bypass());
    assert!(!ceiling().bypass());
}

// ── the tool: offered, schema, proposal refusals ───────────────────────────

#[test]
fn sub_agent_models_the_tool_is_offered_to_the_orchestrator_only_and_not_on_bypass() {
    assert!(sam::tool_for("orchestrator", ceiling()).is_some());
    assert!(
        sam::tool_for(
            "orchestrator",
            Ceiling::new("llama", Some("high"), offered())
        )
        .is_none()
    );
    for agent in ["base3", "browser", "scout", "coder", "reviewer", "writer"] {
        assert!(sam::tool_for(agent, ceiling()).is_none(), "{agent}");
    }
}

/// Child half of the test below: prints the orchestrator's tool names (own env).
#[test]
#[ignore]
fn tools_probe_child() {
    if std::env::var_os("SAM_PROBE").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let names: Vec<String> = harness::tools::all_with(tmp.path(), None, "orchestrator", &[])
        .iter()
        .map(|t| t.def().name)
        .collect();
    println!("NAMES={}", names.join(","));
}

fn probe(parent: &str) -> String {
    let profiles = r#"{"cc": {"model": "opus", "provider": "cc", "tier": 3, "efforts": ["low", "medium"]},
                       "cc_sonnet": {"model": "sonnet", "provider": "cc", "tier": 2, "efforts": ["low"]},
                       "llama": {"model": "l", "provider": "llamacpp", "efforts": []}}"#;
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sub_agent_models::tools_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("SAM_PROBE", "1")
        .env(harness::tools::agents::PROFILES_ENV, profiles)
        .env(harness::tools::agents::PARENT_PROFILE_ENV, parent)
        .env("SAENGHARNESS_LLM_EFFORT", "medium")
        .env_remove(harness::tools::agents::DEPTH_ENV)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("NAMES=").map(String::from))
        .unwrap_or_default()
}

#[test]
fn sub_agent_models_all_with_lists_the_tool_only_when_the_ceiling_has_two_options() {
    let wide = probe("cc");
    assert!(wide.split(',').any(|n| n == SET_SUB_AGENT_MODELS), "{wide}");
    let bypass = probe("llama");
    assert!(bypass.contains("notebook"), "{bypass}");
    assert!(
        !bypass.split(',').any(|n| n == SET_SUB_AGENT_MODELS),
        "{bypass}"
    );
}

#[test]
fn sub_agent_models_schema_enums_come_from_options() {
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let def = tool.def();
    assert_eq!(def.name, SET_SUB_AGENT_MODELS);
    let roles = &def.parameters["properties"]["roles"];
    assert_eq!(
        roles["propertyNames"]["enum"],
        json!(["scout", "coder", "reviewer", "writer", "browser"])
    );
    let entry = &roles["additionalProperties"]["properties"];
    assert_eq!(
        entry["model"]["enum"],
        json!(["cc", "cc_sonnet", "cc_twin"])
    );
    assert_eq!(entry["effort"]["enum"], json!(["low", "medium"]));
    assert_eq!(def.parameters["required"], json!(["roles"]));
}

#[tokio::test]
async fn sub_agent_models_an_invalid_proposal_is_refused_with_the_role_and_nothing_is_posted() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let allowed = "Allowed: cc: low, medium; cc_sonnet: low, medium; cc_twin: low";
    for (roles, needle) in [
        (
            json!({"scout": {"model": "cc_sonnet", "effort": "low"}, "lead": {"model": "cc"}}),
            "lead: not a mappable role",
        ),
        (
            json!({"coder": {"model": "cc_fable", "effort": "low"}}),
            "coder: model `cc_fable` is not an option",
        ),
        (
            json!({"coder": {"model": "cc", "effort": "high"}}),
            "coder: effort `high` is not offered for `cc`",
        ),
        (
            json!({"coder": {"model": "cc"}}),
            "coder: `cc` needs an effort",
        ),
        (
            json!({"coder": {"model": "cc", "effort": "low", "x": 1}}),
            "coder: unknown key `x`",
        ),
    ] {
        let out = tool
            .call(json!({"roles": roles, "reason": "r"}), &c)
            .await
            .unwrap();
        assert!(
            out.contains(&format!("[BLOCKED] set_sub_agent_models: {needle}")),
            "{out}"
        );
        assert!(out.contains(allowed), "{out}");
        assert!(
            out.contains("authorized: [orchestrator]; next: you are the authorized actor"),
            "{out}"
        );
    }
    assert!(
        !proto::dir(&c.session_dir).exists(),
        "a request was written"
    );
    assert!(!sam::store_path(&c.session_dir).exists());
}

// ── the Gate round trip ────────────────────────────────────────────────────

/// Attended, short timeout, events dropped.
fn settings(attended: bool, timeout: Duration) -> approval::Settings {
    approval::Settings {
        tools: Vec::new(),
        attended,
        grants: Vec::new(),
        ordered: Vec::new(),
        timeout,
        models_timeout: timeout,
        poll: Duration::from_millis(10),
        heartbeat: Duration::from_secs(30),
        sink: Arc::new(|_| {}),
    }
}

/// Answers the pending request keyed `models:<role>` with `kind` + `payload`; the request lands
/// in the slot.
fn answer(
    session: &Path,
    role: &str,
    kind: DecisionKind,
    payload: Option<Value>,
) -> Arc<Mutex<Option<Request>>> {
    let seen = Arc::new(Mutex::new(None));
    let slot = seen.clone();
    let session = session.to_path_buf();
    let key = format!("models:{role}");
    tokio::spawn(async move {
        for _ in 0..2000 {
            if let Some(r) = proto::pending(&session).iter().find(|r| r.key == key) {
                *slot.lock().unwrap() = Some(r.clone());
                let d = Decision {
                    decision: kind,
                    by: "owner".into(),
                    at: proto::now_ms(),
                    payload,
                };
                proto::decide(&session, &r.id, d).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("no request to decide");
    });
    seen
}

fn proposal() -> Value {
    json!({"roles": {"scout": {"model": "cc_twin", "effort": "low"}, "coder": {"model": "cc_sonnet", "effort": "medium"}},
           "reason": "scout reads; coder edits"})
}

/// A stored owner entry for `reviewer` that no call names.
fn seed(session: &Path) {
    let mut roles = BTreeMap::new();
    roles.insert(
        "reviewer".to_string(),
        Pick {
            profile: "cc".into(),
            effort: Some("low".into()),
        },
    );
    sam::merge(session, &roles, &["reviewer".to_string()]).unwrap();
}

#[tokio::test]
async fn sub_agent_models_one_card_per_role_and_owner_free_choices_are_merged() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    seed(&c.session_dir);
    let mut coder = BTreeMap::new();
    coder.insert(
        "coder".to_string(),
        Pick {
            profile: "cc".into(),
            effort: Some("high".into()),
        },
    );
    sam::merge(&c.session_dir, &coder, &[]).unwrap();
    let reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_secs(5)),
        "orchestrator",
        "orchestrator",
    );
    // Cross-provider for coder, above the ceiling for scout: the owner is free (G6).
    let seen_coder = answer(
        &c.session_dir,
        "coder",
        DecisionKind::Once,
        Some(
            json!({"roles": {"coder": {"profile": "ds_pro", "effort": null}}, "edited": ["coder"]}),
        ),
    );
    let seen_scout = answer(
        &c.session_dir,
        "scout",
        DecisionKind::Once,
        Some(
            json!({"roles": {"scout": {"profile": "cc_fable", "effort": "high"}}, "edited": ["scout"]}),
        ),
    );
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with("[APPROVED] sub-agent models (owner edited: coder, scout) - active: "),
        "{out}"
    );
    let active: Value = serde_json::from_str(out.split(" - active: ").nth(1).unwrap()).unwrap();
    assert_eq!(
        active,
        json!({"coder": {"provider": "deepseek", "model": "ds_pro", "effort": null},
               "reviewer": {"provider": "cc", "model": "cc", "effort": "low"},
               "scout": {"provider": "cc", "model": "cc_fable", "effort": "high"},
               "*": {"provider": "cc", "model": "cc", "effort": "medium"}})
    );
    // W1-a: one request per role, each holding only its role.
    let req = seen_coder.lock().unwrap().clone().unwrap();
    assert_eq!(req.kind, "sub_agent_models");
    assert_eq!(req.tool, SET_SUB_AGENT_MODELS);
    assert_eq!(req.key, "models:coder");
    assert_eq!(req.reason, "scout reads; coder edits");
    assert_eq!(req.args_preview, "coder: cc_sonnet/medium");
    let mut payload = req.payload.unwrap();
    assert!(
        payload
            .as_object_mut()
            .unwrap()
            .remove("round")
            .unwrap()
            .is_string()
    );
    assert_eq!(
        payload,
        json!({"proposal": {"coder": {"profile": "cc_sonnet", "effort": "medium"}},
               "active": {"coder": {"profile": "cc", "effort": "high", "by": "proposal"}},
               "parent": {"profile": "cc", "provider": "cc", "model": "opus", "effort": "medium"}})
    );
    let req = seen_scout.lock().unwrap().clone().unwrap();
    assert_eq!(req.key, "models:scout");
    assert_eq!(req.args_preview, "scout: cc_twin/low");
    assert_eq!(
        req.payload.unwrap()["proposal"],
        json!({"scout": {"profile": "cc_twin", "effort": "low"}})
    );
    let store = sam::load(&c.session_dir);
    assert_eq!(store.version, 1);
    assert_eq!(store.roles["coder"].profile, "ds_pro");
    assert_eq!(store.roles["coder"].by, "owner");
    assert_eq!(store.roles["reviewer"].profile, "cc");
    // A models: key is never a grant.
    assert!(!reg.gate().granted("models:coder"));
}

#[tokio::test]
async fn sub_agent_models_an_unedited_approval_marks_the_roles_as_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_secs(5)),
        "orchestrator",
        "orchestrator",
    );
    answer(
        &c.session_dir,
        "coder",
        DecisionKind::Once,
        Some(
            json!({"roles": {"coder": {"profile": "cc_sonnet", "effort": "medium"}}, "edited": []}),
        ),
    );
    answer(
        &c.session_dir,
        "scout",
        DecisionKind::Session,
        Some(json!({"roles": {"scout": {"profile": "cc_twin", "effort": "low"}}, "edited": []})),
    );
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with("[APPROVED] sub-agent models - active: "),
        "{out}"
    );
    assert_eq!(sam::load(&c.session_dir).roles["scout"].by, "proposal");
}

/// W1-f / G1: both cards are in flight together. The responder answers only once both request
/// files are pending at the same time; a sequential ask loop never has two (the first role times
/// out before the second is posted), so `both_pending` stays false.
#[tokio::test]
async fn sub_agent_models_the_role_cards_are_posted_at_the_same_time() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_millis(1500)),
        "orchestrator",
        "orchestrator",
    );
    let both_pending = Arc::new(Mutex::new(false));
    let flag = both_pending.clone();
    let session = c.session_dir.clone();
    tokio::spawn(async move {
        for _ in 0..2000 {
            let pending = proto::pending(&session);
            if pending.len() == 2 {
                *flag.lock().unwrap() = true;
                for r in pending {
                    let (role, pick) = match r.key.as_str() {
                        "models:coder" => {
                            ("coder", json!({"profile": "cc_sonnet", "effort": "medium"}))
                        }
                        _ => ("scout", json!({"profile": "cc_twin", "effort": "low"})),
                    };
                    let d = Decision {
                        decision: DecisionKind::Once,
                        by: "owner".into(),
                        at: proto::now_ms(),
                        payload: Some(json!({"roles": {role: pick}, "edited": []})),
                    };
                    proto::decide(&session, &r.id, d).unwrap();
                }
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        *both_pending.lock().unwrap(),
        "the cards were never pending together: {out}"
    );
    assert!(
        out.starts_with("[APPROVED] sub-agent models - active: "),
        "{out}"
    );
}

/// W1-b: one role approved with an owner edit, one role never answered (timeout).
#[tokio::test]
async fn sub_agent_models_an_owner_edit_and_a_timeout_store_the_pick_and_the_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_millis(600)),
        "orchestrator",
        "orchestrator",
    );
    answer(
        &c.session_dir,
        "coder",
        DecisionKind::Once,
        Some(json!({"roles": {"coder": {"profile": "cc", "effort": "low"}}, "edited": ["coder"]})),
    );
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with(
            "[APPROVED] sub-agent models (owner edited: coder; scout auto-approved after timeout) - active: "
        ),
        "{out}"
    );
    let store = sam::load(&c.session_dir);
    let row = |r: &str| (store.roles[r].profile.clone(), store.roles[r].by.clone());
    assert_eq!(row("coder"), ("cc".to_string(), "owner".to_string()));
    assert_eq!(
        row("scout"),
        ("cc_twin".to_string(), "proposal".to_string())
    );
}

/// W1-d: a `reject` decision (a card of the old build) applies that role's proposal.
#[tokio::test]
async fn sub_agent_models_a_reject_decision_applies_that_roles_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    seed(&c.session_dir);
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_secs(5)),
        "orchestrator",
        "orchestrator",
    );
    answer(&c.session_dir, "coder", DecisionKind::Reject, None);
    answer(
        &c.session_dir,
        "scout",
        DecisionKind::Once,
        Some(json!({"roles": {"scout": {"profile": "cc", "effort": "low"}}, "edited": ["scout"]})),
    );
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with(
            "[APPROVED] sub-agent models (owner edited: scout; proposal applied: coder reject) - active: "
        ),
        "{out}"
    );
    assert!(!out.contains("[REJECTED]"), "{out}");
    let store = sam::load(&c.session_dir);
    assert_eq!(store.roles["coder"].profile, "cc_sonnet");
    assert_eq!(store.roles["coder"].by, "proposal");
    assert_eq!(store.roles["scout"].profile, "cc");
    assert_eq!(store.roles["reviewer"].profile, "cc");
}

#[tokio::test]
async fn sub_agent_models_an_invalid_owner_payload_applies_the_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    seed(&c.session_dir);
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_secs(5)),
        "orchestrator",
        "orchestrator",
    );
    for payload in [
        json!({"roles": {"coder": {"profile": "cc_sonnet", "effort": "ultra"}}, "edited": []}),
        json!({"roles": {"coder": {"profile": "ds", "effort": "low"}}, "edited": []}),
        json!({"roles": {"coder": {"profile": "ghost", "effort": null}}, "edited": []}),
        json!({"roles": {"lead": {"profile": "cc", "effort": "low"}}, "edited": []}),
        json!({"nope": 1}),
    ] {
        answer(
            &c.session_dir,
            "coder",
            DecisionKind::Once,
            Some(payload.clone()),
        );
        let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
        let out = tool
            .call(
                json!({"roles": {"coder": {"model": "cc_sonnet", "effort": "medium"}}}),
                &c,
            )
            .await
            .unwrap();
        assert!(
            out.starts_with(
                "[APPROVED] sub-agent models (proposal applied: coder owner_payload_invalid) - active: "
            ),
            "{payload}: {out}"
        );
        let store = sam::load(&c.session_dir);
        assert_eq!(store.roles["coder"].profile, "cc_sonnet", "{payload}");
        assert_eq!(store.roles["coder"].by, "proposal", "{payload}");
        assert_eq!(store.roles["reviewer"].profile, "cc", "{payload}");
    }
}

/// N3: a stored role whose profile is gone is left out of the card's `active`.
#[tokio::test]
async fn sub_agent_models_the_card_active_leaves_out_a_gone_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    seed(&c.session_dir);
    let mut gone = BTreeMap::new();
    gone.insert(
        "writer".to_string(),
        Pick {
            profile: "ghost".into(),
            effort: None,
        },
    );
    sam::merge(&c.session_dir, &gone, &[]).unwrap();
    let _reg = approval::open(
        &c.session_dir,
        settings(true, Duration::from_secs(5)),
        "orchestrator",
        "orchestrator",
    );
    let seen_reviewer = answer(&c.session_dir, "reviewer", DecisionKind::Reject, None);
    let seen_writer = answer(&c.session_dir, "writer", DecisionKind::Reject, None);
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    tool.call(
        json!({"roles": {"reviewer": {"model": "cc_sonnet", "effort": "low"},
                          "writer": {"model": "cc_twin", "effort": "low"}}}),
        &c,
    )
    .await
    .unwrap();
    let active = |s: &Arc<Mutex<Option<Request>>>| {
        s.lock().unwrap().clone().unwrap().payload.unwrap()["active"].clone()
    };
    assert_eq!(
        active(&seen_reviewer),
        json!({"reviewer": {"profile": "cc", "effort": "low", "by": "owner"}})
    );
    assert_eq!(active(&seen_writer), json!({}));
}

/// W2: unattended still posts one card per role (one shared round id); a timeout applies the
/// proposal.
#[tokio::test]
async fn sub_agent_models_unattended_still_asks_per_role_and_timeout_applies_the_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let _reg = approval::open(
        &c.session_dir,
        settings(false, Duration::from_millis(300)),
        "orchestrator",
        "orchestrator",
    );
    let seen_coder = answer(&c.session_dir, "coder", DecisionKind::Timeout, None);
    let seen_scout = answer(&c.session_dir, "scout", DecisionKind::Timeout, None);
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with(
            "[APPROVED] sub-agent models (coder, scout auto-approved after timeout) - active: "
        ),
        "{out}"
    );
    let round = |s: &Arc<Mutex<Option<Request>>>| {
        s.lock().unwrap().clone().unwrap().payload.unwrap()["round"].clone()
    };
    assert!(round(&seen_coder).is_string());
    assert_eq!(round(&seen_coder), round(&seen_scout));
    let store = sam::load(&c.session_dir);
    assert_eq!(store.roles["coder"].profile, "cc_sonnet");
    assert_eq!(store.roles["scout"].profile, "cc_twin");
    assert!(store.roles.values().all(|e| e.by == "proposal"));
}

/// P3: no gate = the proposal applies.
#[tokio::test]
async fn sub_agent_models_without_a_gate_applies_the_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with(
            "[APPROVED] sub-agent models (proposal applied: coder unavailable, scout unavailable) - active: "
        ),
        "{out}"
    );
    assert_eq!(sam::load(&c.session_dir).roles["coder"].by, "proposal");
}

/// P3: only a failed write keeps the previous mapping.
#[tokio::test]
async fn sub_agent_models_a_failed_store_write_keeps_the_mapping_and_is_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    // A directory where the file goes: the rename of the temp file fails.
    std::fs::create_dir_all(sam::store_path(&c.session_dir)).unwrap();
    let tool = sam::tool_for("orchestrator", ceiling()).unwrap();
    let out = tool.call(proposal(), &c).await.unwrap();
    assert!(
        out.starts_with("[NO_DECISION] unavailable - active: "),
        "{out}"
    );
    assert!(sam::store_path(&c.session_dir).is_dir());
}

// ── sub_agents.json ────────────────────────────────────────────────────────

#[test]
fn sub_agent_models_store_missing_or_bad_is_none_and_merge_keeps_other_roles() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(sam::load(s), Store::default());
    assert!(sam::load(s).roles.is_empty());
    std::fs::write(sam::store_path(s), "{nope").unwrap();
    assert!(sam::load(s).roles.is_empty());
    seed(s);
    let mut roles = BTreeMap::new();
    roles.insert(
        "coder".to_string(),
        Pick {
            profile: "cc_sonnet".into(),
            effort: None,
        },
    );
    let store = sam::merge(s, &roles, &[]).unwrap();
    assert_eq!(store.roles.len(), 2);
    let text = std::fs::read_to_string(sam::store_path(s)).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["version"], 1);
    assert_eq!(v["roles"]["coder"]["effort"], Value::Null);
    assert_eq!(v["roles"]["coder"]["by"], "proposal");
    assert_eq!(v["roles"]["reviewer"]["by"], "owner");
    assert!(v["roles"]["coder"]["at"].as_u64().unwrap() > 0);
    // Atomic: no temp file left behind.
    let names: Vec<String> = std::fs::read_dir(s)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["sub_agents.json".to_string()]);
}

// ── the per-turn prompt section ────────────────────────────────────────────

#[test]
fn sub_agent_models_the_turn_section_lists_options_and_the_active_mapping() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let text = sam::section(s, &ceiling()).unwrap();
    assert!(text.starts_with("## Sub-agent models\n"), "{text}");
    assert!(
        text.contains("Children run your own model (cc, effort medium)"),
        "{text}"
    );
    assert!(
        text.contains("call `set_sub_agent_models` once with every role"),
        "{text}"
    );
    assert!(
        text.contains("one card per role")
            && text.contains("an unanswered role runs your proposal"),
        "{text}"
    );
    assert!(
        text.contains("- cc (Opus 5.5, tier 3): low, medium\n"),
        "{text}"
    );
    assert!(
        text.contains("- cc_sonnet (Sonnet 5.5, tier 2): low, medium\n"),
        "{text}"
    );
    assert!(text.contains("- cc_twin (opus-b, tier 3): low\n"), "{text}");
    assert!(
        text.ends_with("Active: none; every role -> baseline."),
        "{text}"
    );
    let mut roles = BTreeMap::new();
    roles.insert(
        "coder".to_string(),
        Pick {
            profile: "cc_sonnet".into(),
            effort: Some("medium".into()),
        },
    );
    sam::merge(s, &roles, &["coder".to_string()]).unwrap();
    let text = sam::section(s, &ceiling()).unwrap();
    assert!(
        text.ends_with("Active: coder -> cc_sonnet/medium (owner); other roles -> baseline."),
        "{text}"
    );
    let prompt = sam::turn_prompt(s, &ceiling(), "do it".into());
    assert!(
        prompt.starts_with("<system>## Sub-agent models\n"),
        "{prompt}"
    );
    assert!(prompt.ends_with("</system>\n\ndo it"), "{prompt}");
}

#[test]
fn sub_agent_models_no_section_on_bypass_and_none_in_the_system_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let bypass = Ceiling::new("llama", Some("high"), offered());
    assert_eq!(sam::section(tmp.path(), &bypass), None);
    assert_eq!(sam::turn_prompt(tmp.path(), &bypass, "p".into()), "p");
    let system = harness::prompt::build_with(tmp.path(), None, "m", "orchestrator", None, None);
    assert!(!system.contains("Sub-agent models"));
}
