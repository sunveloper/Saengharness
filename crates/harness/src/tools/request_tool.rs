//! `request_tool {name, reason}` (docs/designs/anvil-soft-block-and-approval.md Part 2, First
//! consumers 1): the top-level agent asks the owner for a `!tool` bundle through the approval
//! card. Approved = the bundle's tools join the runner's list before the next LLM step
//! ([`crate::approval::Gate::unlock`]); rejected or no decision = nothing changes.

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolCtx, ToolError, invalid, log};
use crate::approval::{self, Answer};
use crate::log::Level;

pub const REQUEST_TOOL: &str = "request_tool";

/// `request_tool`, offering `bundles` (listed `bundle:<name>` keys not yet unlocked).
pub struct RequestTool {
    pub bundles: Vec<String>,
}

/// Bundle names of `keys` (`bundle:<name>`, a known [`super::UNLOCKABLE`] name) minus `unlocked`.
pub fn requestable(keys: &[String], unlocked: &[String]) -> Vec<String> {
    super::UNLOCKABLE
        .iter()
        .filter(|b| keys.iter().any(|k| k == &format!("bundle:{b}")))
        .filter(|b| !unlocked.iter().any(|u| u == *b))
        .map(|b| b.to_string())
        .collect()
}

impl Tool for RequestTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: REQUEST_TOOL.into(),
            description: Some(format!(
                "Ask the owner to unlock a tool bundle for this thread; the call waits for the owner's answer on a card. Requestable: {}. Approved = the bundle's tools are offered from your next step (roblox: from the next turn, only with a session grant).",
                self.bundles.join(", ")
            )),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "enum": self.bundles, "description": "the bundle to unlock"},
                    "reason": {"type": "string", "description": "one line: why this task needs it (shown to the owner)"}
                },
                "required": ["name", "reason"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let name = input
                .get("name")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default(); // silent-ok: empty name is refused just below
            if !self.bundles.contains(&name) {
                return Err(invalid(
                    REQUEST_TOOL,
                    &[(
                        "name".into(),
                        format!("expected one of: {}", self.bundles.join(", ")),
                    )],
                    None,
                ));
            }
            let reason = input
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default(); // silent-ok: the card shows an empty reason
            let key = format!("bundle:{name}");
            let do_instead = "go on without it";
            let Some(gate) = approval::gate(&ctx.session_dir) else {
                log(
                    Level::Error,
                    "approval: no gate for this turn",
                    json!({"key": key, "tool": REQUEST_TOOL, "session": ctx.session_dir.display().to_string(), "next": "approval_timeout cause unavailable"}),
                );
                return Ok(approval::unavailable(&key, do_instead));
            };
            if gate.bundle_unlocked(&key) {
                return Ok(json!({"status": "already_unlocked", "key": key, "next_call": "use the bundle's tools"}).to_string());
            }
            if gate.once_no_tools(&key) {
                log(
                    Level::Info,
                    "approval: approved once from cache",
                    json!({"key": key, "tool": REQUEST_TOOL, "next": "no card; no tools this turn"}),
                );
                return Ok(approval::approved_header(
                    &key,
                    false,
                    "cache",
                    0,
                    Some(&[]),
                ));
            }
            let preview = format!("unlock the {name} tools");
            let answer = gate
                .ask(&key, REQUEST_TOOL, &preview, reason, do_instead)
                .await;
            let (session, by, waited_s) = match answer {
                Answer::Refused(text) => return Ok(text),
                Answer::Granted => (true, "grant".to_owned(), 0),
                Answer::Approved {
                    session,
                    by,
                    waited_s,
                } => (session, by, waited_s),
            };
            let tools = super::bundle_tools(&name);
            let names: Vec<String> = tools.iter().map(|t| t.def().name).collect();
            if tools.is_empty() {
                // roblox: nothing joins mid-turn, so not marked unlocked (a repeat must not
                // answer already_unlocked); the header says no tools arrive this turn.
                log(
                    Level::Info,
                    "approval: bundle approved, no tools this turn",
                    json!({"key": key, "session": session, "next": if session { "tools from the next turn" } else { "nothing carries over" }}),
                );
                if !session {
                    gate.remember_once_no_tools(&key);
                }
            } else {
                log(
                    Level::Info,
                    "approval: bundle unlocked",
                    json!({"key": key, "added_tools": names, "session": session}),
                );
                gate.unlock(&key, tools);
            }
            Ok(approval::approved_header(
                &key,
                session,
                &by,
                waited_s,
                Some(&names),
            ))
        })
    }
}
