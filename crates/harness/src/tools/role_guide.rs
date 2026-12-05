//! `role_guide`: who may do an action (docs/designs/role-guidebook.md D2,
//! docs/orchestrator.md#roles). Offered to every role (`roles::BASE`); text comes from
//! `common::policy::guidebook` with the real `roles::spec(..).offers`, so it cannot drift from
//! the tool filter and the guards.

use common::llm::ToolDef;
use common::policy::guidebook::{
    self, Action, Actor, GUARD_ROUTES, OWNER_TOOL_PREFIXES, authorized, entry,
};
use common::policy::{Class, Role};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolCtx, ToolError, expected, invalid, log};
use crate::log::Level;
use crate::roles;

pub const ROLE_GUIDE: &str = "role_guide";

/// Tools no role row offers but the card names (reached via `agent {agent: "browser"}`).
const NEVER_OFFERED: [&str; 2] = ["browser", "browser_setup"];

/// The tool for the calling role (`tools::all_with` builds it with `Role::of(agent_id)`).
pub struct RoleGuide {
    pub caller: Role,
}

fn offers(role: Role, name: &str) -> bool {
    roles::spec(role).offers(name)
}

/// Every tool name the guidebook covers: each row's tools, each row prefix as `<prefix>*`, the
/// never-offered names and the owner-only prefixes; deduped, first-seen order.
pub fn tool_names() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let rows = Role::ALL.map(roles::spec);
    let names = rows
        .iter()
        .flat_map(|s| s.tools.iter().map(|t| t.to_string()))
        .chain(
            rows.iter()
                .flat_map(|s| s.prefixes.iter().map(|p| format!("{p}*"))),
        )
        .chain(NEVER_OFFERED.iter().map(|t| t.to_string()))
        .chain(OWNER_TOOL_PREFIXES.iter().map(|p| format!("{p}*")));
    for name in names {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

const FORMS: &str = "Accepted action forms: a tool name (e.g. `write_file`, `craft__*`), `write:<class>`, `read:<class>`, `path:<file>`, a guard kind (e.g. `shell:push_main`), or a git word (e.g. `git checkout`, `rebase --continue`).";

/// Raw git words and the `GUARD_ROUTES` kinds whose refusals they hit (kept in line with
/// `policy_guard::refusal_action` and the `common::rule_hook::r7` reasons it keys on).
const GIT_ALIASES: &[(&str, &[&str])] = &[
    (
        "checkout",
        &["shell:child_ref_change", "shell:child_git_redirected"],
    ),
    ("switch", &["shell:child_ref_change"]),
    ("pull", &["shell:child_ref_change"]),
    ("branch", &["shell:child_ref_change"]),
    ("branch -m", &["shell:child_ref_change", "shell:force_push"]),
    ("worktree add", &["shell:child_ref_change"]),
    (
        "rebase",
        &[
            "shell:child_rebase_exec",
            "shell:child_ref_change",
            "shell:child_git_redirected",
        ],
    ),
    // On its own branch the shell guard refuses a ref move as `may not create or move refs`
    // (`shell:child_ref_change`); `child_git_redirected` only for a `-C` form.
    (
        "rebase --continue",
        &["shell:child_ref_change", "shell:child_git_redirected"],
    ),
    ("-C", &["shell:child_git_redirected"]),
    ("commit", &["shell:write_class"]),
    ("push", &["shell:child_push", "shell:push_main"]),
    ("merge", &["shell:push_main"]),
];

/// The alias kinds of `raw` (`git checkout`, `shell:checkout`, `checkout`); `None` = no alias.
fn git_alias(raw: &str) -> Option<&'static [&'static str]> {
    let word = raw.strip_prefix("shell:").unwrap_or(raw).trim();
    let word = word.strip_prefix("git ").unwrap_or(word);
    let word = word.split_whitespace().collect::<Vec<_>>().join(" ");
    GIT_ALIASES
        .iter()
        .find(|(alias, _)| *alias == word)
        .map(|(_, kinds)| *kinds)
}

/// The single guard kind a free text maps to through [`GIT_ALIASES`] (whole-word match of the
/// alias, e.g. `git -C other worktree write` -> `-C`); `None` unless exactly one alias hits and
/// it has exactly one kind.
fn free_text_kind(raw: &str) -> Option<&'static str> {
    let text = format!(" {} ", raw.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut hits = GIT_ALIASES
        .iter()
        .filter(|(alias, _)| text.contains(&format!(" {alias} ")));
    match (hits.next(), hits.next()) {
        (Some((_, [kind])), None) => Some(kind),
        _ => None,
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = std::mem::replace(&mut row[0], i + 1);
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Up to 3 guard kinds nearest to `raw`: substring matches on the words after `shell:` first,
/// then the smallest edit distance.
fn nearest_kinds(raw: &str) -> Vec<&'static str> {
    let word = raw
        .strip_prefix("shell:")
        .unwrap_or(raw)
        .trim()
        .to_lowercase();
    let tail = |k: &'static str| k.split_once(':').map_or(k, |(_, t)| t);
    let words: Vec<&str> = word
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .collect();
    let mut kinds: Vec<(bool, usize, &'static str)> = GUARD_ROUTES
        .iter()
        .map(|r| {
            let t = tail(r.kind);
            let sub = !word.is_empty() && (t.contains(&word) || word.contains(t))
                || words.iter().any(|w| t.contains(w));
            (!sub, edit_distance(&word, t), r.kind)
        })
        .collect();
    kinds.sort();
    kinds.into_iter().take(3).map(|(_, _, k)| k).collect()
}

/// The unknown-action hint: nearest kinds plus a pointer to the full list (no catalog dump).
fn did_you_mean(raw: &str) -> String {
    format!(
        "Did you mean: {}? Call role_guide with no args for the full list.",
        nearest_kinds(raw).join(", ")
    )
}

fn class_of_id(id: &str) -> Option<Class> {
    Class::ALL.into_iter().find(|c| c.id() == id)
}

fn ids(actors: &[Actor]) -> String {
    actors.iter().map(|a| a.id()).collect::<Vec<_>>().join(", ")
}

/// What `caller` does next given who may do the action.
fn hint(caller: Role, actors: &[Actor]) -> String {
    if actors.contains(&Actor::Role(caller)) {
        return "your role may do this".into();
    }
    if !caller.top_level() {
        return format!(
            "your role may not; report it to your caller as blocked (authorized: {})",
            ids(actors)
        );
    }
    match actors.first() {
        Some(Actor::Role(r)) => format!("delegate: agent {{agent: \"{}\", brief}}", r.id()),
        Some(Actor::Browser) => "delegate: agent {agent: \"browser\"}".into(),
        Some(Actor::Tool(t)) => format!("use {t}"),
        Some(Actor::Owner) | None => "owner only: a capability gap, ask the owner".into(),
    }
}

impl RoleGuide {
    fn card(&self, role: Role, tools: &[&str]) -> String {
        entry(role, tools, &offers).render()
    }

    fn own(&self, tools: &[&str]) -> String {
        let others: Vec<&str> = Role::ALL
            .into_iter()
            .filter(|r| *r != self.caller)
            .map(Role::id)
            .collect();
        format!(
            "{}\nother roles: {} (role_guide {{role}} for a card)\n",
            self.card(self.caller, tools),
            others.join(", ")
        )
    }

    fn one(&self, action: &Action) -> String {
        let actors = authorized(action, &offers);
        let mut out = format!("action {}\nauthorized: {}\n", action.key(), ids(&actors));
        if let Action::Guard { kind, .. } = action
            && let Some(r) = guidebook::route(kind)
        {
            out.push_str(&format!("refuses: {}\n", r.what));
        }
        out.push_str(&format!("route: {}\n", hint(self.caller, &actors)));
        out
    }

    fn action(&self, raw: &str, ctx: &ToolCtx, tools: &[String]) -> Result<String, ToolError> {
        let bad = |msg: String| invalid(ROLE_GUIDE, &[("action".into(), msg)], Some(FORMS));
        if let Some(path) = raw.strip_prefix("path:") {
            if path.trim().is_empty() {
                return Err(bad("`path:` needs a file path".into()));
            }
            let class = crate::policy_guard::class_of(ctx, path.trim());
            return Ok(format!(
                "path {} (class: {})\n{}{}",
                path.trim(),
                class.id(),
                self.one(&Action::Write(class)),
                self.one(&Action::Read(class))
            ));
        }
        for (prefix, write) in [("write:", true), ("read:", false)] {
            if let Some(id) = raw.strip_prefix(prefix) {
                let Some(class) = class_of_id(id) else {
                    let all: Vec<&str> = Class::ALL.iter().map(|c| c.id()).collect();
                    return Err(bad(format!(
                        "unknown class `{id}`; classes: {}",
                        all.join(", ")
                    )));
                };
                let action = if write {
                    Action::Write(class)
                } else {
                    Action::Read(class)
                };
                return Ok(self.one(&action));
            }
        }
        if let Some(r) = GUARD_ROUTES.iter().find(|r| r.kind == raw) {
            return Ok(self.one(&Action::Guard {
                id: r.id,
                kind: r.kind,
            }));
        }
        if let Some(kinds) = git_alias(raw) {
            let answers: Vec<String> = kinds
                .iter()
                .filter_map(|k| guidebook::route(k))
                .map(|r| {
                    self.one(&Action::Guard {
                        id: r.id,
                        kind: r.kind,
                    })
                })
                .collect();
            return Ok(format!(
                "`{raw}` maps to: {}\n{}",
                kinds.join(", "),
                answers.join("")
            ));
        }
        let prefixed = |p: &str| raw.starts_with(p.trim_end_matches('*'));
        let known = tools
            .iter()
            .any(|t| t == raw || (t.ends_with('*') && prefixed(t)));
        if known {
            return Ok(self.one(&Action::Tool(raw)));
        }
        if let Some(kind) = free_text_kind(raw)
            && let Some(r) = guidebook::route(kind)
        {
            return Ok(format!(
                "`{raw}` maps to: {kind}\n{}",
                self.one(&Action::Guard {
                    id: r.id,
                    kind: r.kind
                })
            ));
        }
        Err(invalid(
            ROLE_GUIDE,
            &[("action".into(), format!("unknown action `{raw}`"))],
            Some(&did_you_mean(raw)),
        ))
    }
}

/// `key` as an optional string; any other type is an invalid-parameter issue.
fn opt_str<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
        other => Err(invalid(
            ROLE_GUIDE,
            &[(key.into(), expected("string", other))],
            None,
        )),
    }
}

impl Tool for RoleGuide {
    fn def(&self) -> ToolDef {
        let role_ids: Vec<&str> = Role::ALL.iter().map(|r| r.id()).collect();
        ToolDef {
            name: ROLE_GUIDE.into(),
            description: Some(
                "Who may do an action. No args: your role's card (what you may do, and who may do the rest) plus the other roles. `role`: that role's card. `action`: who is authorized and the route to take (a tool name, `write:<class>`, `read:<class>`, `path:<file>`, or a guard kind such as `shell:push_main`). Ask before you try an action your role may lack.".into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "role": {"type": "string", "enum": role_ids, "description": "Role id whose card to show."},
                    "action": {"type": "string", "description": "Tool name, write:<class>, read:<class>, path:<file>, or a guard kind."}
                },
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
            let role = opt_str(&input, "role")?;
            let action = opt_str(&input, "action")?;
            let names = tool_names();
            let tools: Vec<&str> = names.iter().map(String::as_str).collect();
            let result = match (role, action) {
                (_, Some(a)) => self.action(a, ctx, &names),
                (Some(id), None) => match Role::of(id) {
                    Some(r) => Ok(self.card(r, &tools)),
                    None => {
                        let all: Vec<&str> = Role::ALL.iter().map(|r| r.id()).collect();
                        Err(invalid(
                            ROLE_GUIDE,
                            &[(
                                "role".into(),
                                format!("unknown role `{id}`; roles: {}", all.join(", ")),
                            )],
                            None,
                        ))
                    }
                },
                (None, None) => Ok(self.own(&tools)),
            };
            let outcome = if result.is_ok() { "ok" } else { "invalid" };
            log(
                Level::Info,
                "role_guide: answered",
                json!({"op": "role_guide", "caller": self.caller.id(), "role": role, "action": action, "outcome": outcome}),
            );
            result
        })
    }
}
