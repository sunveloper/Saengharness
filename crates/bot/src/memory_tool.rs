// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! The harness `memory` tool, run in-process by the
//! bin over `memory::curated` on the bot's own DB. Doc: docs/harness.md#memory-tool.
//!
//! The bot's `harness_turn` sets the env ([`harness_env`], via `MemoryUi::harness_env`); the
//! harness opens its own connection per call. A staged write (approval on, or a delete on a
//! review turn) lands in `memory_pending`, so `!memory pending` shows it on the owner's card.

use std::path::Path;

use common::llm::Message;
use memory::curated::{CuratedSettings, Mode, ObservationRows, Store, ToolTurn};
use serde_json::{Value, json};

use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{Button, ButtonStyle};

use crate::mcp_memory::HarnessTool;
use crate::t;

/// The bot DB (`saengharness.db`); unset = the tool is not offered.
pub const DB_ENV: &str = "SAENGHARNESS_MEMORY_DB";
/// The thread's memory project key; `""` = no repo bound (target `memory` unavailable).
pub const PROJECT_ENV: &str = "SAENGHARNESS_MEMORY_PROJECT";
/// `1` = stage every write for the owner; the resolved runtime switch (`MemoryUi::approval`).
pub const APPROVAL_ENV: &str = "SAENGHARNESS_MEMORY_WRITE_APPROVAL";
const ENABLED_ENV: &str = "SAENGHARNESS_MEMORY_ENABLED";
const USER_ENABLED_ENV: &str = "SAENGHARNESS_MEMORY_USER_ENABLED";
/// Owner turns between review nudges; `0` = off (`CuratedSettings::nudge_interval`).
pub const NUDGE_INTERVAL_ENV: &str = "SAENGHARNESS_MEMORY_NUDGE_INTERVAL";
const LIMIT_ENV: &str = "SAENGHARNESS_MEMORY_CHAR_LIMIT";
const USER_LIMIT_ENV: &str = "SAENGHARNESS_MEMORY_USER_CHAR_LIMIT";
/// `memory_pending.origin` of a write the harness tool staged.
pub const ORIGIN: &str = "harness";
const TOOL_NAME: &str = "memory";

const DESCRIPTION: &str = "Keep durable facts in persistent memory. Whatever is stored here is shown to every future session on this repo, whichever model runs it, so each entry must earn its place: short, factual, high-signal.

How: put every change for a store into ONE call with an `operations` array (items are {action, content?, old_text?}). The batch is all-or-nothing and the character limit is checked only against the end result, so one call can drop or shorten stale entries and add a new one even when the add alone would not fit. The reply reports usage as current/limit chars and says when the update is complete; do not send it again. Use the top-level action/content/old_text fields only for one isolated change.

When: only for facts that hold in every session, whatever the task: who the owner is, stable facts about the environment, standing conventions. Progress on the current task does not belong here.

Language: write every entry in English, even when the conversation is in another language; translate what the owner said. Names, paths, code, commands and error strings stay verbatim.

If full: an add that would pass the limit is refused and the reply lists the current entries. Send one batch that removes or tightens enough stale entries and adds the new fact in the same call.

Targets: 'user' = who the owner is (name, role, preferences, working style). 'memory' = your notes for this repo (environment, conventions, tool quirks, lessons learned).

Skip: trivial or obvious facts, anything cheap to rediscover, raw data dumps, task progress, logs of finished work, temporary TODO state.

Example:
<memory_params_example>
{
  \"target\": \"memory\",
  \"operations\": [
    {
      \"action\": \"remove\",
      \"old_text\": \"Tests run with nose\"
    },
    {
      \"action\": \"add\",
      \"content\": \"Tests run with pytest; the owner approves each run first.\"
    }
  ]
}
</memory_params_example>";

/// The tool definition the harness exposes.
pub fn harness_tool() -> HarnessTool {
    let action = json!({"type": "string", "enum": ["add", "replace", "remove"]});
    HarnessTool {
        name: "memory".into(),
        tool: "memory",
        description: DESCRIPTION.into(),
        parameters: json!({
            "type": "object",
            "description": "Save, rewrite or drop durable facts in persistent memory that outlives this session.",
            "properties": {
                "target": {
                    "type": "string",
                    "enum": ["memory", "user"],
                    "description": "Store to change: 'memory' for notes about this repo, 'user' for the owner's profile."
                },
                "action": {
                    "type": "string",
                    "enum": ["add", "replace", "remove"],
                    "description": "Single-change shape only. Leave it out when you send 'operations'."
                },
                "content": {
                    "type": "string",
                    "description": "Entry text for 'add' and 'replace'. On 'replace' this is the whole new entry: the matched entry is overwritten, so repeat anything worth keeping. 'new_text' is accepted as an alias."
                },
                "old_text": {
                    "type": "string",
                    "description": "Needed for 'replace' and 'remove': a short substring that matches exactly one existing entry. It only finds the entry; it is not cut out of it."
                },
                "new_text": {
                    "type": "string",
                    "description": "Alias of 'content' (the whole new entry, not a patch). 'content' wins when both are set."
                },
                "operations": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": action,
                            "content": {
                                "type": "string",
                                "description": "Entry text for add/replace; on replace, the whole new entry. Alias: 'new_text'."
                            },
                            "new_text": {
                                "type": "string",
                                "description": "Alias of 'content' inside one operation."
                            },
                            "old_text": {
                                "type": "string",
                                "description": "Substring that picks the entry to replace or remove."
                            }
                        },
                        "required": ["action"],
                        "additionalProperties": false
                    },
                    "description": "Batch shape: every change for one store, applied all-or-nothing and checked against the limit only after the last one. Use it for more than one change, or to make room before an add."
                }
            },
            "required": ["target"],
            "additionalProperties": false
        }),
    }
}

/// The tool env for one harness turn (`MemoryUi::harness_env` passes the resolved approval).
pub fn harness_env(
    db: &Path,
    project: Option<&str>,
    settings: &CuratedSettings,
    approval: bool,
) -> Vec<(String, String)> {
    let flag = |on: bool| if on { "1" } else { "0" }.to_string();
    vec![
        (DB_ENV.into(), db.to_string_lossy().into_owned()),
        (PROJECT_ENV.into(), project.unwrap_or_default().into()), // silent-ok: no project is an empty env value, Option
        (APPROVAL_ENV.into(), flag(approval)),
        (ENABLED_ENV.into(), flag(settings.memory_enabled)),
        (USER_ENABLED_ENV.into(), flag(settings.user_enabled)),
        (LIMIT_ENV.into(), settings.memory_limit.to_string()),
        (USER_LIMIT_ENV.into(), settings.user_limit.to_string()),
        (
            NUDGE_INTERVAL_ENV.into(),
            settings.nudge_interval.to_string(),
        ),
    ]
}

/// The bot writes every value ([`harness_env`]): `1` = on, a limit is a plain integer.
fn settings_from(env: &dyn Fn(&str) -> Option<String>) -> CuratedSettings {
    let d = CuratedSettings::default();
    let flag = |key, default| env(key).map_or(default, |v| v.trim() == "1");
    let limit = |key, default| {
        env(key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
    };
    CuratedSettings {
        memory_enabled: flag(ENABLED_ENV, d.memory_enabled),
        user_enabled: flag(USER_ENABLED_ENV, d.user_enabled),
        memory_limit: limit(LIMIT_ENV, d.memory_limit),
        user_limit: limit(USER_LIMIT_ENV, d.user_limit),
        nudge_interval: limit(NUDGE_INTERVAL_ENV, d.nudge_interval as usize) as u32,
        write_approval: flag(APPROVAL_ENV, false),
    }
}

/// One `memory` call: the store from `env`, the write,
/// then the per-turn consolidation cap. A DB failure is a failed result, never a panic.
pub fn harness_call(
    mut args: Value,
    turn: &mut ToolTurn,
    env: &dyn Fn(&str) -> Option<String>,
) -> Value {
    // The TS schema's `coerceToArray`: a JSON-string batch is parsed.
    if let Some(Value::String(raw)) = args.get("operations")
        && let Ok(parsed @ Value::Array(_)) = serde_json::from_str::<Value>(raw)
    {
        args["operations"] = parsed;
    }
    let Some(db) = env(DB_ENV).filter(|d| !d.trim().is_empty()) else {
        return store_error(&format!("{DB_ENV} is not set"));
    };
    let mut conn = match common::store::open(Path::new(&db), &[memory::MIGRATIONS]) {
        Ok(conn) => conn,
        Err(e) => return store_error(&e.to_string()),
    };
    let settings = settings_from(env);
    let project = env(PROJECT_ENV).filter(|p| !p.trim().is_empty());
    let mut store = Store::new(&mut conn, &ObservationRows, project.as_deref(), &settings);
    let mode = Mode {
        review_turn: turn.review_turn,
        approval: settings.write_approval,
        origin: ORIGIN,
    };
    let out = turn.cap(store.tool(&args, mode));
    serde_json::to_value(out).unwrap_or_else(|e| store_error(&e.to_string()))
}

fn store_error(reason: &str) -> Value {
    json!({"success": false, "error": format!("Memory store error: {reason}")})
}

// ── Review nudge (TS `reviewNudge`, `sdk/src/run.ts` + `tools/memory.ts`) ──

/// Opens the review block; an owner turn holding it ends the count (`turns_since_memory`).
pub const NUDGE_TAG: &str = "[Memory review]";
pub const NUDGE_BODY: &str = "[Memory review] Before you finish, look back over this conversation for anything worth saving with the memory tool. There are two stores and each fact goes in exactly one: target \"user\" is who the owner is — persona, preferences, communication and work style, personal details they shared, how they expect you to behave; target \"memory\" is the environment you work in — tool quirks, project conventions, config gotchas, paths and endpoints that matter. Saving a fact to both bloats both until they hit their limits; the wrong store hides it from the next session. If only one target is available, use that one. If something stands out, save it once, in the right store. If nothing is worth saving, do not call the memory tool.";
/// The review gate's delete rule: the bot DB always has `memory_pending`, so a delete stages.
pub const NUDGE_GATE: &str = " In this turn an add is saved at once; a replace or remove is staged for the owner's approval.";

/// An owner prompt, not a harness `<system>` note or compaction text (summary, or the
/// `harness::compact::CONTINUATION_TEXT` stand-in; the bot does not link the harness).
fn owner_turn(text: &str) -> bool {
    !text.starts_with("<system>")
        && !text.starts_with("<conversation_summary>")
        && !text.starts_with("Continue the existing assistant turn from the historical memory")
}

/// Owner turns since the last `memory` call or review nudge, the current one included. Read
/// from history, so it survives a resumed session; compaction restarts the count.
pub fn turns_since_memory(history: &[Message]) -> u32 {
    let mut count = 1;
    for message in history.iter().rev() {
        match message {
            Message::Assistant { tool_calls, .. }
                if tool_calls.iter().any(|c| c.name == TOOL_NAME) =>
            {
                break;
            }
            Message::User(text) if owner_turn(text) => {
                if text.contains(NUDGE_TAG) {
                    break;
                }
                count += 1;
            }
            _ => {}
        }
    }
    count
}

/// Design prompt-injections step 3 (B, 2026-12-07): the nudge is no longer appended every Nth
/// turn. The owner presses "review memory" ([`REVIEW_TOOL_ID`]), whose turn text is
/// [`NUDGE_BODY`]; on that turn (the prompt holds [`NUDGE_TAG`]) this returns the delete rule
/// [`NUDGE_GATE`] to append, which also marks the turn a review turn (the harness stages a
/// replace/remove). `None` on any other turn, without the `memory` tool, or with no store on.
/// `history` stays for the hook's signature; [`turns_since_memory`] still reads the tag.
pub fn review_nudge(
    prompt: &str,
    _history: &[Message],
    tool_names: &[String],
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !prompt.contains(NUDGE_TAG) || !tool_names.iter().any(|n| n == TOOL_NAME) {
        return None;
    }
    let settings = settings_from(env);
    let repo_on = env(PROJECT_ENV).is_some_and(|p| !p.trim().is_empty()) && settings.memory_enabled;
    if !repo_on && !settings.user_enabled {
        return None;
    }
    Some(NUDGE_GATE.trim_start().to_owned())
}

// ── Review button (design prompt-injections step 3 B) ──

/// Router kind of the "review memory" button: `saengharness:memreview:<tool|marker>`.
pub const REVIEW_KIND: &str = "memreview";
/// The button on a harness thread: the turn text is [`NUDGE_BODY`] (the `memory` tool).
pub const REVIEW_TOOL_ID: &str = "saengharness:memreview:tool";
/// The button on a CLI thread: the turn text is `memory::curated::NUDGE` (`SAENGHARNESS_MEMORY`
/// marker lines, its delete rule included).
pub const REVIEW_MARKER_ID: &str = "saengharness:memreview:marker";

/// The turn a review button starts; `None` = not one of them.
pub fn review_prompt(custom_id: &str) -> Option<&'static str> {
    match custom_id {
        REVIEW_TOOL_ID => Some(NUDGE_BODY),
        REVIEW_MARKER_ID => Some(memory::curated::NUDGE),
        _ => None,
    }
}

/// The card line that goes with [`review_button`].
pub fn review_line() -> String {
    t!(
        th: "🧠 **ถึงรอบทบทวน memory** กดปุ่มให้โมเดลเก็บสิ่งที่ควรจำจากเธรดนี้ (ไม่กด = ไม่มีอะไรเกิดขึ้น)",
        en: "🧠 **Memory review is due** Press the button to have the model save what is worth keeping from this thread (nothing happens unless you press it)"
    )
    .to_owned()
}

/// The "review memory" button: [`REVIEW_TOOL_ID`] on a harness backend, else [`REVIEW_MARKER_ID`].
pub fn review_button(harness: bool) -> Component {
    let id = if harness {
        REVIEW_TOOL_ID
    } else {
        REVIEW_MARKER_ID
    };
    Component::Button(Button {
        id: None,
        custom_id: Some(id.to_owned()),
        disabled: false,
        emoji: None,
        label: Some(t!(th: "🧠 ทบทวน memory", en: "🧠 Review memory").to_owned()),
        style: ButtonStyle::Secondary,
        url: None,
        sku_id: None,
    })
}
