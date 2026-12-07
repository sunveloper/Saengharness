//! Orchestrator roles in the harness (ROADMAP §Roles, owner gate A 2026-11-25). The role ids
//! live in `common::policy` (the guard matrix keys on them); this module holds what a role gets
//! in this process: its tool list ([`RoleSpec`], used by `tools::all_with`), its rule file
//! (`assets/roles/<role>.md`, data-dir override [`DIR_ENV`]) and its prompt identity
//! (`prompt::build_with`). Rules: docs/orchestrator.md#roles.

use std::path::{Path, PathBuf};

pub use common::policy::Role;

use crate::log::{Level, Logger};

/// Env: the dir whose `<role>.md` replaces the embedded rule file (the bot sets `<data>/roles`;
/// `bot::harness::ROLES_DIR_ENV`). Unset or a missing file = the embedded text. An override
/// changes wording only: the tools come from [`RoleSpec`], which no file can widen.
pub const DIR_ENV: &str = "SAENGHARNESS_ROLES_DIR";

/// What one role is offered. `tools` = exact tool names (built-ins and host tools), `prefixes`
/// = host tool families offered whole (`craft__`, `rust__`, `computer__`). A name in neither is
/// never offered (least privilege at provisioning, ROADMAP §Per-role tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleSpec {
    pub role: Role,
    pub tools: &'static [&'static str],
    pub prefixes: &'static [&'static str],
    /// The embedded rule file (`assets/roles/<role>.md`).
    pub rules: &'static str,
    /// Skills on for the whole session (ROADMAP D13): (name, intensity; "" = none), inlined in
    /// the system prompt (`prompt::build_with`) and loadable through `skill`. Texts:
    /// `skills::embedded`.
    pub active: &'static [(&'static str, &'static str)],
    /// Skills only listed in the `skill` tool (embedded copies, lowest precedence).
    pub listed: &'static [&'static str],
}

/// Every role's default active skill (owner D13: caveman ultra for every role).
const CAVEMAN: (&str, &str) = ("caveman", "ultra");

/// Every role's share: read, search, shell, web, skills, the role guidebook.
const BASE: [&str; 9] = [
    "read_files",
    "glob",
    "code_search",
    "run_terminal_command",
    "task_output",
    "web_search",
    "read_url",
    "skill",
    "role_guide",
];

/// Curated memory + memory search host tools: the owner's memory belongs to the orchestrator.
pub const MEMORY_TOOLS: [&str; 4] = [
    "memory",
    "repo-memory__mem_search",
    "repo-memory__outline",
    "repo-memory__unfold",
];

// `notebook` landed in M5; `merge_branch` and `add_repo` in M7d.
const ORCHESTRATOR_TOOLS: &[&str] = &[
    "read_files",
    "glob",
    "code_search",
    "run_terminal_command",
    "task_output",
    "web_search",
    "read_url",
    "skill",
    "role_guide",
    "write_file",
    "str_replace",
    "write_todos",
    "ask_user",
    "agent",
    "send_message",
    "memory",
    "repo-memory__mem_search",
    "repo-memory__outline",
    "repo-memory__unfold",
    "schedule_wakeup",
    "notebook",
    "merge_branch",
    "merge_main",
    "add_repo",
    "set_sub_agent_models",
];
const SCOUT_TOOLS: &[&str] = &BASE;
const CODER_TOOLS: &[&str] = &[
    "read_files",
    "glob",
    "code_search",
    "run_terminal_command",
    "task_output",
    "web_search",
    "read_url",
    "skill",
    "role_guide",
    "write_file",
    "str_replace",
    "write_todos",
];
const REVIEWER_TOOLS: &[&str] = &[
    "read_files",
    "glob",
    "code_search",
    "run_terminal_command",
    "task_output",
    "web_search",
    "read_url",
    "skill",
    "role_guide",
    "write_todos",
    "computer_use",
];
const WRITER_TOOLS: &[&str] = CODER_TOOLS;

const SPECS: [RoleSpec; 5] = [
    RoleSpec {
        role: Role::Orchestrator,
        tools: ORCHESTRATOR_TOOLS,
        prefixes: &[],
        rules: include_str!("../../../assets/roles/orchestrator.md"),
        active: &[("role-orchestrator", ""), CAVEMAN],
        listed: &[
            "superpowers",
            "spec",
            "converge",
            "scrutinize",
            "caveman-review",
            "caveman-commit",
        ],
    },
    RoleSpec {
        role: Role::Scout,
        tools: SCOUT_TOOLS,
        prefixes: &["craft__"],
        rules: include_str!("../../../assets/roles/scout.md"),
        active: &[("role-scout", ""), CAVEMAN],
        // `graft` is `disable-model-invocation: true` (user-only): a model can neither see nor
        // load it, so listing it would offer nothing.
        listed: &[],
    },
    RoleSpec {
        role: Role::Coder,
        tools: CODER_TOOLS,
        prefixes: &["rust__"],
        rules: include_str!("../../../assets/roles/coder.md"),
        active: &[("role-coder", ""), CAVEMAN, ("ponytail", "")],
        listed: &["caveman-commit", "caveman-review"],
    },
    RoleSpec {
        role: Role::Reviewer,
        tools: REVIEWER_TOOLS,
        prefixes: &["computer__"],
        rules: include_str!("../../../assets/roles/reviewer.md"),
        active: &[("role-reviewer", ""), CAVEMAN, ("scrutinize", "")],
        listed: &["caveman-review", "converge"],
    },
    RoleSpec {
        role: Role::Writer,
        tools: WRITER_TOOLS,
        prefixes: &[],
        rules: include_str!("../../../assets/roles/writer.md"),
        active: &[("role-writer", ""), CAVEMAN],
        listed: &["spec"],
    },
];

/// The row of `role`.
pub fn spec(role: Role) -> &'static RoleSpec {
    SPECS
        .iter()
        .find(|s| s.role == role)
        .expect("every role has a spec row")
}

impl RoleSpec {
    /// `name` is offered to this role.
    pub fn offers(&self, name: &str) -> bool {
        self.tools.contains(&name) || self.prefixes.iter().any(|p| name.starts_with(p))
    }

    pub fn offers_ask_user(&self) -> bool {
        self.offers("ask_user")
    }

    pub fn offers_memory(&self) -> bool {
        MEMORY_TOOLS.iter().any(|t| self.offers(t))
    }

    pub fn offers_agents(&self) -> bool {
        self.offers("agent") || self.offers("send_message")
    }

    /// Every skill this role gets in the `skill` tool: active first, then listed.
    pub fn skill_names(&self) -> Vec<&'static str> {
        self.active
            .iter()
            .map(|(n, _)| *n)
            .chain(self.listed.iter().copied())
            .collect()
    }
}

/// The names in `names` this role is offered, order kept (the pure filter `tools::all_with`
/// applies to the built tools).
pub fn filter<'a>(role: Role, names: &[&'a str]) -> Vec<&'a str> {
    let spec = spec(role);
    names.iter().copied().filter(|n| spec.offers(n)).collect()
}

/// Specialty names (`brief.specialty`, wired in M6 as an active skill; ROADMAP D17).
pub const SPECIALTY_NAMES: [&str; 4] = ["backend", "frontend", "infra", "data"];

/// The skill of the specialty `name` (`specialty-<name>`, embedded); `None` = unknown name.
pub fn specialty(name: &str) -> Option<String> {
    SPECIALTY_NAMES
        .contains(&name)
        .then(|| format!("specialty-{name}"))
}

/// `role`'s own method skill (`assets/skills/role-<id>/SKILL.md`, ROADMAP D15/D19): its
/// Workflow, Evidence and Report; the first entry of its [`RoleSpec::active`].
pub fn role_skill(role: Role) -> String {
    format!("role-{}", role.id())
}

/// Headings a rule file may hold (ROADMAP D15): everything else is method, in the role skill.
pub const RULE_SECTIONS: [&str; 2] = ["## Identity", "## Boundaries"];

/// Why `text` (a role or specialty skill) is not method only (ROADMAP D15/D19); empty = method
/// only. A guard tag, a `## Identity`/`## Boundaries` section or a bullet or numbered step that
/// starts with `Never`/`Do not` is a rule, which belongs in a rule file with its guard.
pub fn method_issues(text: &str) -> Vec<String> {
    let mut issues = Vec::new();
    if text.contains("[guard:") {
        issues.push("holds a guard tag (a rule belongs in the rule file)".to_string());
    }
    for heading in RULE_SECTIONS {
        if text.lines().any(|l| l.trim_end() == heading) {
            issues.push(format!("holds the rule section `{heading}`"));
        }
    }
    for line in text.lines() {
        let item = line.trim_start();
        let item = item
            .strip_prefix("- ")
            .or_else(|| {
                let digits = item.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
                (digits > 0)
                    .then(|| item[digits..].strip_prefix(". "))
                    .flatten()
            })
            .unwrap_or("");
        if item.starts_with("Never") || item.starts_with("Do not") {
            let short: String = item.chars().take(60).collect();
            issues.push(format!("prohibition (a rule without a guard): {short}"));
        }
    }
    issues
}

/// The override dir from [`DIR_ENV`]; unset or blank = none.
pub fn dir_from_env() -> Option<PathBuf> {
    std::env::var_os(DIR_ENV)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// The rule file text of `role`, trimmed: `<dir>/<role>.md` when it exists and is not blank,
/// else the embedded one; CRLF read as LF (a Windows checkout embeds CRLF). An unreadable
/// override logs WARN and falls back.
pub fn rules_text(role: Role, dir: Option<&Path>) -> String {
    let embedded = spec(role).rules.trim().replace("\r\n", "\n");
    let Some(path) = dir.map(|d| d.join(format!("{}.md", role.id()))) else {
        return embedded; // silent-ok: no override dir = the shipped text
    };
    if !path.exists() {
        return embedded; // silent-ok: no override file for this role = the shipped text
    }
    match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => {
            let text = text.trim().replace("\r\n", "\n");
            let issues = pairing_issues(role, &text);
            if issues.is_empty() {
                return text;
            }
            Logger::from_env().stderr(
                Level::Warn,
                "roles: override breaks the rule-guard pairing",
                Some(serde_json::json!({"role": role.id(), "path": path.display().to_string(), "issues": issues, "next": "embedded text"})),
            );
            embedded
        }
        Ok(_) => {
            Logger::from_env().stderr(
                Level::Warn,
                "roles: override file empty",
                Some(serde_json::json!({"role": role.id(), "path": path.display().to_string(), "next": "embedded text"})),
            );
            embedded
        }
        Err(e) => {
            Logger::from_env().stderr(
                Level::Warn,
                "roles: override file unreadable",
                Some(serde_json::json!({"role": role.id(), "path": path.display().to_string(), "error": e.to_string(), "next": "embedded text"})),
            );
            embedded
        }
    }
}

/// The `## Boundaries` rules of a rule file, one per bullet (a wrapped bullet joined into one
/// line; a non-bullet line before the first bullet counts as a rule too). D9: every one is a rule.
pub fn boundaries(text: &str) -> Vec<String> {
    let Some(start) = text.find("## Boundaries") else {
        return Vec::new(); // silent-ok: no section = no rules; pairing_issues reports it
    };
    let rest = &text[start + "## Boundaries".len()..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    let mut rules: Vec<String> = Vec::new();
    for line in rest[..end].lines().map(str::trim).filter(|l| !l.is_empty()) {
        match (line.strip_prefix("- "), rules.last_mut()) {
            (Some(bullet), _) => rules.push(bullet.to_string()),
            (None, Some(last)) => {
                last.push(' ');
                last.push_str(line);
            }
            (None, None) => rules.push(line.to_string()),
        }
    }
    rules
}

/// Rule prefixes whose backticked items must equal the guard's own table (the semantic half of
/// the pairing): write classes = `policy::may_write` Allow|Scoped, read classes =
/// `policy::check_read` Deny, lacked tools = not in the role's [`RoleSpec`] row.
pub const WRITE_RULE: &str = "File classes you may write";
pub const READ_RULE: &str = "File classes you may not read";
pub const TOOLS_RULE: &str = "Tools you lack";

/// Every built-in or host tool the harness can offer some role: every row's exact tools plus
/// the bundle and host-family names in `common::tool_names`. The completeness half of the
/// `Tools you lack` pairing; a family may be named by one `<prefix>*` glob. Drift test:
/// `every_registry_tool_is_in_the_universe`.
fn universe() -> Vec<&'static str> {
    let mut all: Vec<&str> = SPECS.iter().flat_map(|s| s.tools.iter().copied()).collect();
    all.extend(common::tool_names::BUNDLE_AND_HOST_TOOLS);
    all.sort_unstable();
    all.dedup();
    all
}

/// The rule starting with `prefix` and its backticked items before the first `. `.
fn listed<'a>(rules: &'a [String], prefix: &str) -> Option<(&'a str, Vec<&'a str>)> {
    let rule = rules.iter().find(|r| r.starts_with(prefix))?;
    let list = rule[prefix.len()..].split(". ").next().unwrap_or("");
    Some((rule, list.split('`').skip(1).step_by(2).collect()))
}

fn ids(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items
}

/// Why `text` (a rule file of `role`) breaks the rule-guard pairing (D9/D10,
/// docs/orchestrator.md#rule-guard-pairing); empty = paired. Every `## Boundaries` rule ends in
/// a `[guard: <id>]` of a built guard covering this role; every such guard has a rule; the
/// listed rules match the guard's table.
pub fn pairing_issues(role: Role, text: &str) -> Vec<String> {
    use common::policy::{
        Access, Class, GUARD_FILE_READ, GUARD_FILE_WRITE, GUARD_LANGUAGE, GUARD_TOOLS, GUARDS,
        MAX_QUOTED_NON_ENGLISH, Verdict, check_read, guard, guard_tags, may_write,
    };
    let rules = boundaries(text);
    let mut issues = Vec::new();
    if rules.is_empty() {
        issues.push("no `## Boundaries` rules".to_string());
    }
    for heading in text.lines().filter(|l| l.starts_with("## ")) {
        if !RULE_SECTIONS.contains(&heading.trim_end()) {
            issues.push(format!(
                "section `{}` is not a rule section (method goes in the `{}` skill)",
                heading.trim_end(),
                role_skill(role)
            ));
        }
    }
    for rule in &rules {
        let short: String = rule.chars().take(60).collect();
        let tags = guard_tags(rule);
        if tags.is_empty() {
            issues.push(format!("rule without a guard: {short}"));
        }
        for id in tags {
            match guard(id) {
                None => issues.push(format!("unknown guard `{id}`: {short}")),
                Some(g) if !g.roles.contains(&role) => issues.push(format!(
                    "guard `{id}` does not cover the {} role: {short}",
                    role.id()
                )),
                Some(_) => {}
            }
        }
    }
    let tagged = |id: &str| rules.iter().find(|r| guard_tags(r).contains(&id));
    for g in GUARDS.iter().filter(|g| g.roles.contains(&role)) {
        if tagged(g.id).is_none() {
            issues.push(format!("guard `{}` has no rule", g.id));
        }
    }
    let mut expect = |prefix: &str, id: &str, want: Vec<String>| match listed(&rules, prefix) {
        None => issues.push(format!("no `{prefix}:` rule for guard `{id}`")),
        Some((rule, items)) => {
            if !guard_tags(rule).contains(&id) {
                issues.push(format!("the `{prefix}` rule is not tagged `{id}`"));
            }
            let got = ids(items.iter().map(|s| s.to_string()).collect());
            if got != ids(want.clone()) {
                issues.push(format!("`{prefix}` lists {got:?}, the guard has {want:?}"));
            }
        }
    };
    if guard(GUARD_FILE_WRITE).is_some_and(|g| g.roles.contains(&role)) {
        let writable = Class::ALL
            .into_iter()
            .filter(|c| matches!(may_write(role, *c), Access::Allow | Access::Scoped))
            .map(|c| c.id().to_string())
            .collect();
        expect(WRITE_RULE, GUARD_FILE_WRITE, writable);
    }
    let unreadable = Class::ALL
        .into_iter()
        .filter(|c| matches!(check_read(role, *c), Verdict::Deny { .. }))
        .map(|c| c.id().to_string())
        .collect();
    expect(READ_RULE, GUARD_FILE_READ, unreadable);
    match listed(&rules, TOOLS_RULE) {
        None => issues.push(format!("no `{TOOLS_RULE}:` rule for guard `{GUARD_TOOLS}`")),
        Some((rule, items)) => {
            if !guard_tags(rule).contains(&GUARD_TOOLS) {
                issues.push(format!(
                    "the `{TOOLS_RULE}` rule is not tagged `{GUARD_TOOLS}`"
                ));
            }
            if items.is_empty() {
                issues.push(format!("`{TOOLS_RULE}` lists no tool"));
            }
            let spec = spec(role);
            for item in &items {
                let offered = match item.strip_suffix('*') {
                    Some(prefix) => universe()
                        .iter()
                        .any(|t| t.starts_with(prefix) && spec.offers(t)),
                    None => spec.offers(item),
                };
                let dead = item
                    .strip_suffix('*')
                    .is_some_and(|p| !universe().iter().any(|t| t.starts_with(p)));
                if dead {
                    issues.push(format!(
                        "`{TOOLS_RULE}` names `{item}`, which matches no tool"
                    ));
                } else if offered {
                    let what = if item.ends_with('*') {
                        "covers an offered tool"
                    } else {
                        "the role is offered"
                    };
                    issues.push(format!("`{TOOLS_RULE}` names `{item}`, which {what}"));
                }
            }
            for tool in universe().iter().filter(|t| !spec.offers(t)) {
                let named = items
                    .iter()
                    .any(|i| i == tool || i.strip_suffix('*').is_some_and(|p| tool.starts_with(p)));
                if !named {
                    issues.push(format!(
                        "`{TOOLS_RULE}` does not name `{tool}` (a tool the role lacks)"
                    ));
                }
            }
        }
    }
    if let Some(rule) = tagged(GUARD_LANGUAGE)
        && !rule.contains(&MAX_QUOTED_NON_ENGLISH.to_string())
    {
        issues.push(format!(
            "the `{GUARD_LANGUAGE}` rule does not state the {MAX_QUOTED_NON_ENGLISH}-letter cap"
        ));
    }
    issues
}

/// The `## Identity` paragraph of a rule file; `None` when the section is missing or empty.
pub fn identity(text: &str) -> Option<String> {
    let start = text.find("## Identity")? + "## Identity".len();
    let rest = &text[start..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    let body = rest[..end].trim();
    (!body.is_empty()).then(|| body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `## ` headings of `text`, in order.
    fn headings(text: &str) -> Vec<&str> {
        text.lines().filter(|l| l.starts_with("## ")).collect()
    }

    /// ROADMAP D15: a rule file is `## Identity` + `## Boundaries`, nothing else; the method
    /// lives in the role skill (`role-<id>`), every specialty in its `specialty-<name>` skill.
    #[test]
    fn every_rule_file_holds_only_identity_and_boundaries() {
        for role in Role::ALL {
            let text = rules_text(role, None);
            assert_eq!(
                headings(&text),
                ["## Identity", "## Boundaries"],
                "{}",
                role.id()
            );
            assert!(identity(&text).is_some(), "{}", role.id());
            let thai = |c: char| ('\u{0E00}'..='\u{0E7F}').contains(&c);
            assert!(!text.chars().any(thai), "{}: English only", role.id());
        }
        for name in SPECIALTY_NAMES {
            let skill = specialty(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(skill, format!("specialty-{name}"));
            assert!(crate::skills::embedded(&skill).is_some(), "{skill}");
        }
        assert_eq!(specialty("other"), None);
    }

    /// ROADMAP D15/D19: a role or specialty skill is method only. It holds no guard tag, no
    /// `## Identity`/`## Boundaries` section and no `Never`/`Do not` bullet (a prohibition is a
    /// rule and needs a guard), and it has the method sections.
    #[test]
    fn role_and_specialty_skills_hold_method_only() {
        let names: Vec<String> = Role::ALL
            .iter()
            .map(|r| role_skill(*r))
            .chain(SPECIALTY_NAMES.iter().map(|n| format!("specialty-{n}")))
            .collect();
        for name in &names {
            let text = crate::skills::embedded(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(method_issues(&text), Vec::<String>::new(), "{name}");
            let fields = crate::skills::frontmatter(&text).unwrap();
            let got = fields.iter().find(|(k, _)| k == "name").map(|(_, v)| v);
            assert_eq!(got, Some(name), "{name}");
            let body = crate::skills::body(&text);
            assert!(body.contains("## Workflow"), "{name}");
            assert!(body.contains("## Evidence"), "{name}");
        }
        for role in Role::ALL {
            let body = crate::skills::embedded(&role_skill(role)).unwrap();
            assert!(body.contains("## Report"), "{}", role.id());
        }
    }

    #[test]
    fn method_issues_names_every_rule_shape() {
        let has = |text: &str, want: &str| method_issues(text).iter().any(|i| i.contains(want));
        assert!(method_issues("## Workflow\n\n1. Read.\n").is_empty());
        assert!(has("## Workflow\n- x [guard: tools]\n", "guard tag"));
        assert!(has("## Boundaries\n- x\n", "`## Boundaries`"));
        assert!(has("## Identity\nYou are\n", "`## Identity`"));
        assert!(has("## Evidence\n- Never guess.\n", "prohibition"));
        assert!(has("## Evidence\n  - Do not guess.\n", "prohibition"));
        assert!(has("## Workflow\n2. Never skip.\n", "prohibition"));
        assert!(method_issues("## Evidence\n- Say never only in quotes.\n").is_empty());
    }

    #[test]
    fn the_filter_offers_each_role_exactly_its_row_host_tools_included() {
        let all = [
            "read_files",
            "write_file",
            "str_replace",
            "glob",
            "write_todos",
            "skill",
            "ask_user",
            "run_terminal_command",
            "task_output",
            "code_search",
            "web_search",
            "read_url",
            "agent",
            "send_message",
            "browser",
            "browser_setup",
            "gemini-subagent__gemini_subagent",
            "memory",
            "repo-memory__mem_search",
            "repo-memory__outline",
            "repo-memory__unfold",
            "role_guide",
            "schedule_wakeup",
            "notebook",
            "merge_branch",
            "merge_main",
            "add_repo",
            "craft__craft_find",
            "craft__craft_schema",
            "craft__craft_call",
            "roblox__find",
            "computer_use",
            "computer__find",
            "computer__schema",
            "computer__call",
            "rust__find",
            "rust__schema",
            "rust__call",
        ];
        let base = [
            "read_files",
            "glob",
            "skill",
            "run_terminal_command",
            "task_output",
            "code_search",
            "web_search",
            "read_url",
            "role_guide",
        ];
        let with = |extra: &[&'static str]| -> Vec<&'static str> {
            let mut want: Vec<&str> = base.iter().chain(extra).copied().collect();
            want.sort();
            want
        };
        let got = |role| {
            let mut g = filter(role, &all);
            g.sort();
            g
        };
        assert_eq!(
            got(Role::Orchestrator),
            with(&[
                "write_file",
                "str_replace",
                "write_todos",
                "ask_user",
                "agent",
                "send_message",
                "memory",
                "repo-memory__mem_search",
                "repo-memory__outline",
                "repo-memory__unfold",
                "schedule_wakeup",
                "notebook",
                "merge_branch",
                "merge_main",
                "add_repo",
            ])
        );
        assert_eq!(
            got(Role::Scout),
            with(&[
                "craft__craft_find",
                "craft__craft_schema",
                "craft__craft_call"
            ])
        );
        assert_eq!(
            got(Role::Coder),
            with(&[
                "write_file",
                "str_replace",
                "write_todos",
                "rust__find",
                "rust__schema",
                "rust__call",
            ])
        );
        assert_eq!(
            got(Role::Reviewer),
            with(&[
                "write_todos",
                "computer_use",
                "computer__find",
                "computer__schema",
                "computer__call",
            ])
        );
        assert_eq!(
            got(Role::Writer),
            with(&["write_file", "str_replace", "write_todos"])
        );
        for role in Role::ALL {
            let s = spec(role);
            assert_eq!(s.offers_ask_user(), role.top_level(), "{}", role.id());
            assert_eq!(s.offers_memory(), role.top_level(), "{}", role.id());
            assert_eq!(s.offers_agents(), role.top_level(), "{}", role.id());
            assert!(!s.offers("gemini-subagent__gemini_subagent"));
            assert!(!s.offers("browser"));
        }
    }

    /// Role guidebook D2 (closes the W1 stand-in gap): every tool of every real row has an
    /// authorized actor through the real `offers`, and that actor includes the row's role.
    #[test]
    fn every_row_tool_has_an_authorized_actor_via_the_real_offers() {
        use common::policy::guidebook::{Action, Actor, authorized};
        let offers = |r: Role, n: &str| spec(r).offers(n);
        for s in SPECS {
            for tool in s.tools {
                let who = authorized(&Action::Tool(tool), &offers);
                assert!(
                    who.contains(&Actor::Role(s.role)),
                    "{}: {tool}",
                    s.role.id()
                );
            }
            for p in s.prefixes {
                let name = format!("{p}x");
                let who = authorized(&Action::Tool(&name), &offers);
                assert!(
                    who.contains(&Actor::Role(s.role)),
                    "{}: {name}",
                    s.role.id()
                );
            }
        }
    }

    #[test]
    fn an_override_replaces_the_text_and_a_blank_or_missing_one_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let embedded = spec(Role::Coder).rules.trim().replace("\r\n", "\n");
        assert_eq!(rules_text(Role::Coder, None), embedded);
        assert_eq!(rules_text(Role::Coder, Some(dir.path())), embedded);
        // An override that keeps the pairing is used.
        let stock_identity = identity(&embedded).unwrap();
        let custom = embedded.replacen(&stock_identity, "You are a custom coder.", 1);
        std::fs::write(dir.path().join("coder.md"), &custom).unwrap();
        let text = rules_text(Role::Coder, Some(dir.path()));
        assert_eq!(identity(&text).as_deref(), Some("You are a custom coder."));
        // One with a method section (D15) is not either.
        std::fs::write(
            dir.path().join("coder.md"),
            format!("{custom}\n\n## Workflow\n\n1. Custom step.\n"),
        )
        .unwrap();
        assert_eq!(rules_text(Role::Coder, Some(dir.path())), embedded);
        // One that drops a rule's guard tag (or every rule) is not: WARN, embedded text.
        std::fs::write(
            dir.path().join("coder.md"),
            "## Identity\n\nYou are a custom coder.\n",
        )
        .unwrap();
        assert_eq!(rules_text(Role::Coder, Some(dir.path())), embedded);
        std::fs::write(dir.path().join("scout.md"), "  \n").unwrap();
        assert_eq!(
            rules_text(Role::Scout, Some(dir.path())),
            rules_text(Role::Scout, None)
        );
        // A directory where the file goes: unreadable, WARN, embedded text.
        std::fs::create_dir(dir.path().join("writer.md")).unwrap();
        assert_eq!(
            rules_text(Role::Writer, Some(dir.path())),
            rules_text(Role::Writer, None)
        );
    }

    #[test]
    fn every_role_has_caveman_ultra_and_every_skill_it_names_is_embedded() {
        for role in Role::ALL {
            let s = spec(role);
            // D19: the role's own method first, then caveman ultra (D13).
            assert_eq!(s.active[0].0, role_skill(role), "{}", role.id());
            assert_eq!(s.active[1], ("caveman", "ultra"), "{}", role.id());
            for name in s.skill_names() {
                let text = crate::skills::embedded(name)
                    .unwrap_or_else(|| panic!("{}: {name} not embedded", role.id()));
                assert!(!text.contains('\r'), "{name}: CRLF kept");
                let fields = crate::skills::frontmatter(&text).unwrap();
                let got = fields.iter().find(|(k, _)| k == "name").map(|(_, v)| v);
                assert_eq!(got.map(String::as_str), Some(name), "{}", role.id());
                let body = crate::skills::body(&text);
                assert!(!body.starts_with("---") && !body.is_empty(), "{name}");
            }
        }
        assert!(spec(Role::Coder).active.contains(&("ponytail", "")));
        assert!(spec(Role::Reviewer).active.contains(&("scrutinize", "")));
        assert_eq!(crate::skills::embedded("no-such-skill"), None);
    }

    /// ROADMAP D9/D10: every shipped rule file pairs each `## Boundaries` rule with a built
    /// guard and each guard covering the role with a rule; the listed classes and tools match.
    #[test]
    fn every_rule_file_pairs_each_rule_with_a_guard_and_each_guard_with_a_rule() {
        for role in Role::ALL {
            let text = rules_text(role, None);
            assert_eq!(
                pairing_issues(role, &text),
                Vec::<String>::new(),
                "{}",
                role.id()
            );
            assert!(!boundaries(&text).is_empty(), "{}", role.id());
        }
    }

    #[test]
    fn a_broken_pairing_is_named() {
        let coder = rules_text(Role::Coder, None);
        let has = |issues: &[String], want: &str| issues.iter().any(|i| i.contains(want));
        // A rule without its tag, and so a guard without a rule.
        let untagged = coder.replacen(" [guard: worktree] [guard: workspace]", "", 1);
        let issues = pairing_issues(Role::Coder, &untagged);
        assert!(has(&issues, "rule without a guard"), "{issues:?}");
        assert!(has(&issues, "guard `worktree` has no rule"), "{issues:?}");
        // A new unguarded rule.
        let extra = coder.replacen("## Boundaries\n", "## Boundaries\n\n- Never push.\n", 1);
        assert!(has(
            &pairing_issues(Role::Coder, &extra),
            "rule without a guard: Never push."
        ));
        // An unknown guard id, and a guard that does not cover the role.
        let unknown = coder.replacen("[guard: worktree]", "[guard: ruleless]", 1);
        assert!(has(
            &pairing_issues(Role::Coder, &unknown),
            "unknown guard `ruleless`"
        ));
        let scout = rules_text(Role::Scout, None).replacen(
            "[guard: tools]",
            "[guard: tools] [guard: worktree]",
            1,
        );
        assert!(has(
            &pairing_issues(Role::Scout, &scout),
            "does not cover the scout role"
        ));
        // The listed classes must equal the matrix, the lacked tools must not be offered.
        let wide = rules_text(Role::Writer, None).replacen("`docs`", "`docs`, `source`", 1);
        assert!(has(&pairing_issues(Role::Writer, &wide), "the guard has"));
        let offered = coder.replacen("`ask_user`", "`ask_user`, `write_file`", 1);
        assert!(has(
            &pairing_issues(Role::Coder, &offered),
            "names `write_file`"
        ));
        // Completeness: a lacked tool the bullet omits is named; a glob over an offered tool is not ok.
        let missing = coder.replacen("`send_message`, ", "", 1);
        assert!(
            has(
                &pairing_issues(Role::Coder, &missing),
                "does not name `send_message`"
            ),
            "{:?}",
            pairing_issues(Role::Coder, &missing)
        );
        let wide_glob = coder.replacen("`ask_user`", "`ask_user`, `rust__*`", 1);
        assert!(has(
            &pairing_issues(Role::Coder, &wide_glob),
            "names `rust__*`, which covers an offered tool"
        ));
        let no_cap = coder.replace("200", "many");
        assert!(has(&pairing_issues(Role::Coder, &no_cap), "200-letter cap"));
        assert!(has(
            &pairing_issues(Role::Coder, "## Identity\n\nx\n"),
            "no `## Boundaries` rules"
        ));
        // D15: a method section in a rule file is named (it belongs in the role skill).
        let method = format!("{coder}\n\n## Workflow\n\n1. Read the task.\n");
        assert!(
            has(
                &pairing_issues(Role::Coder, &method),
                "section `## Workflow` is not a rule section"
            ),
            "{:?}",
            pairing_issues(Role::Coder, &method)
        );
    }

    #[test]
    fn a_glob_that_matches_no_tool_is_named() {
        let coder = rules_text(Role::Coder, None);
        let dead = coder.replacen("`ask_user`", "`ask_user`, `nosuch__*`", 1);
        let issues = pairing_issues(Role::Coder, &dead);
        assert!(
            issues
                .iter()
                .any(|i| i.contains("names `nosuch__*`, which matches no tool")),
            "{issues:?}"
        );
    }

    /// Drift guard: every tool the registry can build (any role row, bundle, ask-tier unlock)
    /// must be in `universe()`, else the `Tools you lack` completeness check misses it.
    #[test]
    fn every_registry_tool_is_in_the_universe() {
        let cwd = std::env::temp_dir();
        let bundles = vec!["browser".to_string(), "roblox".to_string()];
        let ask = vec!["bundle:browser".to_string(), "bundle:roblox".to_string()];
        let uni = universe();
        let mut ids: Vec<&str> = Role::ALL.iter().map(|r| r.id()).collect();
        ids.push("base3");
        ids.push(crate::agent::BROWSER_AGENT);
        for id in ids {
            for t in crate::tools::all_with_requestable(&cwd, None, id, &bundles, &ask) {
                let name = t.def().name;
                assert!(
                    uni.contains(&name.as_str()),
                    "`{name}` (agent {id}) missing from universe()"
                );
            }
        }
        for b in crate::tools::UNLOCKABLE {
            for t in crate::tools::bundle_tools(b) {
                let name = t.def().name;
                assert!(
                    uni.contains(&name.as_str()),
                    "bundle tool `{name}` missing from universe()"
                );
            }
        }
        for t in [
            crate::tools::request_tool::REQUEST_TOOL,
            crate::tools::merge::MERGE_MAIN,
        ] {
            assert!(uni.contains(&t), "`{t}` missing from universe()");
        }
    }

    #[test]
    fn boundaries_join_wrapped_bullets() {
        let text = "## Identity\n\nx\n\n## Boundaries\n\n- one\n  more [guard: a]\n- two\n\n## Workflow\n- not a rule\n";
        assert_eq!(boundaries(text), vec!["one more [guard: a]", "two"]);
        assert_eq!(
            common::policy::guard_tags("x [guard: a] [guard: b]"),
            vec!["a", "b"]
        );
    }

    #[test]
    fn identity_is_the_first_section_body_only() {
        assert_eq!(
            identity("## Identity\n\nOne.\nTwo.\n\n## Boundaries\n- x").as_deref(),
            Some("One.\nTwo.")
        );
        assert_eq!(identity("## Boundaries\n- x"), None);
        assert_eq!(identity("## Identity\n\n## Boundaries"), None);
        assert_eq!(identity("## Identity\nlast").as_deref(), Some("last"));
    }
}
