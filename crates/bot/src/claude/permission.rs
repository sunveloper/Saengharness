//! `can_use_tool` policy for the SDK client (`claude/sdk.rs`): allow every tool (the print
//! transport's behaviour) or deny the tools on a list. A list entry is `Tool` (every call) or
//! `Tool(arg)` (calls whose main argument is `arg`; a trailing `*` or `:*` matches by prefix, e.g.
//! `Bash(git push:*)`, `Agent(statusline-setup)`). Doc: `docs/claude.md#sdk-protocol-client-claudesdkrs`.

use serde_json::{Value, json};
use std::fmt;

/// One deny-list entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub tool: String,
    /// `None` = every call of `tool`.
    pub arg: Option<String>,
}

/// Input keys holding a tool's main argument, first present wins.
const ARG_KEYS: [&str; 8] = [
    "subagent_type",
    "command",
    "file_path",
    "notebook_path",
    "url",
    "pattern",
    "skill",
    "query",
];

/// The CLI lists its sub-agent tool as `Task` while flags and OpenBot name it `Agent`.
fn same_tool(rule: &str, tool: &str) -> bool {
    fn canon(t: &str) -> &str {
        if t == "Task" { "Agent" } else { t }
    }
    canon(rule) == canon(tool)
}

impl Rule {
    /// `Tool` or `Tool(arg)`; `None` for a blank or malformed entry.
    pub fn parse(entry: &str) -> Option<Rule> {
        let entry = entry.trim();
        if entry.is_empty() {
            return None;
        }
        let Some((tool, rest)) = entry.split_once('(') else {
            return Some(Rule {
                tool: entry.to_string(),
                arg: None,
            });
        };
        let arg = rest.strip_suffix(')')?.trim();
        let tool = tool.trim();
        (!tool.is_empty() && !arg.is_empty()).then(|| Rule {
            tool: tool.to_string(),
            arg: Some(arg.to_string()),
        })
    }

    pub fn matches(&self, tool: &str, input: &Value) -> bool {
        if !same_tool(&self.tool, tool) {
            return false;
        }
        let Some(want) = &self.arg else {
            return true;
        };
        let Some(got) = ARG_KEYS
            .iter()
            .find_map(|k| input.get(*k).and_then(Value::as_str))
        else {
            return false;
        };
        match want.strip_suffix('*') {
            Some(prefix) => got.starts_with(prefix.strip_suffix(':').unwrap_or(prefix)),
            None => got == want,
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.arg {
            Some(a) => write!(f, "{}({a})", self.tool),
            None => write!(f, "{}", self.tool),
        }
    }
}

/// Answer to one `can_use_tool` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny { message: String },
}

impl Decision {
    /// The `response` body of the `control_response`: allow echoes the input unchanged.
    pub fn response(&self, input: &Value) -> Value {
        match self {
            Decision::Allow => json!({"behavior": "allow", "updatedInput": input}),
            Decision::Deny { message } => json!({"behavior": "deny", "message": message}),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny { .. } => "deny",
        }
    }
}

/// Empty deny list = allow all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub deny: Vec<Rule>,
}

impl Policy {
    pub fn allow_all() -> Self {
        Self::default()
    }

    /// Deny the listed entries; a malformed entry is skipped (WARN), never widened to the tool.
    pub fn deny_list<I, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let deny = entries
            .into_iter()
            .filter_map(|e| {
                let e = e.as_ref();
                let rule = Rule::parse(e);
                if rule.is_none() && !e.trim().is_empty() {
                    tracing::warn!(
                        entry = e,
                        next = "entry skipped",
                        "claude: sdk permission rule malformed"
                    );
                }
                rule
            })
            .collect();
        Self { deny }
    }

    pub fn decide(&self, tool: &str, input: &Value) -> Decision {
        match self.deny.iter().find(|r| r.matches(tool, input)) {
            Some(rule) => Decision::Deny {
                message: format!("The tool {rule} is blocked by the host's policy."),
            },
            None => Decision::Allow,
        }
    }
}
