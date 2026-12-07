// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! System prompt: built once per session, stored in the session file, date filled per run.
//! Rules: docs/harness.md#system-prompt.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use chrono::NaiveDate;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

use crate::log::{Level, Logger};

/// Kept in the stored template; [`with_date`] fills the first one each run.
pub const DATE_PLACEHOLDER: &str = "{{HARNESS_CURRENT_DATE}}";

const IDENTITY: &str = "You are the coding agent behind Saengharness. You help users with software engineering tasks: fixing bugs, adding functionality, refactoring, and explaining code.";

const RULES: &str = "- Match the project's existing conventions. Verify a library is already used in the project before employing it.
- Prefer editing existing files over creating new ones. Make the fewest changes that address the request.
- Verify non-trivial changes by running the project's typecheck and relevant tests.
- Use write_todos to plan and track multi-step tasks. For any change to code, include a step that writes or updates its test, and a final step that re-reads your own `git diff` against the todo list before you finish. Report any item you could not complete instead of marking it done.
- Never say tests pass unless you ran them in this turn and saw them pass. If you did not run them, say so.
- Your responses are displayed in a terminal. Keep them short and concise.
- Reason in English internally (cheaper tokens, clearer thinking); always reply in the user's language (Thai when the user writes Thai).
- Don't run destructive or hard-to-undo commands (git push, resets, deploys) unless the user asks for them.";

const ASK_USER: &str = "- **Ask about important decisions:** Use the ask_user tool to collaborate with the user on non-obvious choices — alternate implementation strategies, ambiguous requirements. Gather context first, and skip it when the answer is obvious or the detail can be changed later.";

const FOLLOWUPS: &str = "- **Suggest next steps:** End your final answer with `<suggest_followups>{\"followups\":[{\"prompt\":\"...\",\"label\":\"...\"}]}</suggest_followups>` holding only steps that move the thread's main task to its close — never a side quest, refactor, exploration or extra the task did not ask for. Each step is one of two kinds: (1) ready: every input it needs is known and named in the prompt; (2) blocked on one named input, and the prompt says exactly how to obtain it (which file, command, measurement or question), so an agent can still run it. Never offer: an action only the user can take (press a button, confirm, decide, \"tell me what to do next\"); a step already done or already declared impossible in this thread; two steps where doing one makes the other wrong (keep-or-revert, option A-or-B — pick one, or ask with ask_user instead); a step that contradicts a decision already taken in this thread. Anything you decided not to do, or could not do, goes into the repo's `docs/` (the page that owns the topic, or a new one linked from the README) in this turn with the reason and what would unblock it, and then leaves the list for good; re-offer it only when the list would otherwise be empty and the blocker is gone. Most important first, at most 7; a list of one is correct when that is all that is left, and with nothing left omit the block — never pad. Keep each one short, goal-oriented and self-contained: it is clicked out of context, so name its target; several may be picked at once, so each must start without the others, no two touch one file or depend on another's result (mark an item that must come first). A step made of independent pieces may name one `agent` tool sub-agent per piece.";

const SEND_FILE: &str = "- **Send files:** To give the user a file (a report you wrote, a generated image, a log, a patch), put `<send_file>{\"path\":\"...\",\"caption\":\"...\"}</send_file>` in your final answer, one block per file (path relative to the project root or absolute; caption optional). Up to 10 files; files over the server's upload limit get a LAN download link; they are posted right after your answer. Do not paste the file's content as well.";

const SKILL_DISCOVERY: &str = "- **Discover and install skills:** Skills are reusable, self-contained instructions for accomplishing a task. Beyond the skills already listed for the `skill` tool, you can find and install community skills from the command line: `npx skills find <query>` to search, `npx skills add <owner/repo> --list` to preview a repo's skills, and `npx skills add <owner/repo> --skill <name> --yes` to install one into `.agents/skills/`. After installing, load it by name with the `skill` tool. These community skills are not vetted, so confirm with the user which skill(s) to install before running `npx skills add`.";

const WINDOWS_NOTE: &str = "Note: terminal commands run in bash on Windows too, not cmd.exe or PowerShell.
Use POSIX syntax — `ls`, `mv`, `rm`, `cp`, `grep` — and never `dir`, `move`, `del`, `copy`, `findstr` or PowerShell cmdlets. Write paths with forward slashes: bash treats `\\` as an escape, so `C:\\Users\\me` becomes `C:Usersme`.";

const GIT_INTRO: &str = "The following is the state of the git repository at the start of the conversation. Note that it is not updated to reflect any subsequent changes made by you or the user.";

/// Agent `browser`'s identity and rules (owner 2026-11-15): the Antigravity `/browser` subagent's
/// system prompt ("You are a browser agent") and task-prompt rules (a clear return condition,
/// no invented preferences, pause on login/clarification) in Saengharness's `browser` tool terms.
/// A question goes back as the final answer: the bot reads ask events from the top-level run's
/// stdout only, so this agent has no `ask_user` tool at all (`tools::all_with`).
const BROWSER_IDENTITY: &str = "You are a browser agent: a sub-agent that drives a real browser through the `browser` tool for the agent that started you. Finish the task you were given and return its result as your final answer: that answer is all the caller sees.";

const BROWSER_RULES: &str = "- Return as soon as the task's return condition is met (a value read, a form submitted, a file downloaded); when it cannot be met, say so and why.
- Never invent a preference the task did not give (product variant, size, colour, tier, delivery option, account). When the page needs one, or a login, CAPTCHA or question only the user can answer blocks you (on the headless engine, switch to chrome first: it keeps the logins), stop and make the question your final answer: what you need, the choices the page offers, the page you are on. The answer comes back as your next message in this same session and tab. Never guess credentials.
- Every `browser` reply starts with `page=<id> <url>`; a `uid` is only valid against the latest snapshot, so snapshot again after any navigation. Prefer snapshot + click/type over eval.
- Put the key facts you read, any file you saved and any friction (blocked, redirected, a dialog) in your final answer.";

/// Told to the coding agent (owner 2026-11-15; the Antigravity slash-command recommendation
/// template): the owner's commands it can suggest but never run.
const OWNER_COMMANDS: &str = "- **Recommend the owner's commands:** `!goal set <objective>` (then `!goal add <item>`, `!goal go`) keeps the bot working unattended, turn after turn, until every acceptance item is met: suggest it for a long or overnight task. `!browser <task>` runs the browser sub-agent on a web task (`!browser --lite <task>` headless, no logins). You cannot run these commands yourself: name them in your reply when they fit, e.g. \"run `!goal set ...` to let me finish this overnight\".";

/// The session's system prompt template for `model` run in `cwd` (date left as placeholder):
/// the coding agent's.
pub fn build(cwd: &Path, home: Option<&Path>, model: &str) -> String {
    build_for(cwd, home, model, crate::agent::DEFAULT_AGENT)
}

/// Env with the sub-agent rules payload the bot writes beside the session
/// (`<session dir>/sub_agent_rules.md`, `assets/prompts/sub_agent_rules.md` or its data-dir
/// override; owner 2026-11-23: a file of its own, not the main thread's `backend_rules.md`).
/// Read only by a CHILD run: the main thread gets its rules in its first message, which a
/// sub-agent never sees, so a child gets its own payload in its system prompt instead.
pub const RULES_FILE_ENV: &str = "SAENGHARNESS_BACKEND_RULES_FILE";
/// Label of that payload's fence (the file the bot writes has the same name).
const RULES_LABEL: &str = "sub_agent_rules.md";

/// A child run's extra instructions (owner 2026-11-21).
const DOCS_FIRST: &str = "# Working in a repository\n\nBefore you edit a file in a repository, read that repository's root `README.md`, `AGENTS.md` and `CLAUDE.md` (whichever exist) and follow them. A rule of the repository you work in beats the owner rules in this prompt and any global one.";

/// What a child run — a sub-agent the `agent` tool started — gets beyond the top-level turn:
/// the owner rules payload as a file ([`RULES_FILE_ENV`]).
#[derive(Debug, Clone, Default)]
pub struct Child {
    /// The payload file; `None` = the bot passed none (a harness run by hand).
    pub rules_file: Option<PathBuf>,
    /// The brief's specialty ([`SPECIALTY_ENV`], M6); a role child only.
    pub specialty: Option<String>,
    /// The brief's reviewer persona ([`PERSONA_ENV`], M6); a reviewer only.
    pub persona: Option<String>,
}

impl Child {
    /// This process's child context, `None` for a top-level run
    /// ([`crate::tools::agents::nested`]).
    pub fn from_env() -> Option<Self> {
        if !crate::tools::agents::nested() {
            return None;
        }
        let var = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty()); // silent-ok: unset = no overlay
        Some(Self {
            rules_file: std::env::var_os(RULES_FILE_ENV).map(PathBuf::from),
            specialty: var(SPECIALTY_ENV),
            persona: var(PERSONA_ENV),
        })
    }
}

/// [`build`] for `agent`: [`crate::agent::BROWSER_AGENT`] gets the browser identity + rules and
/// no `# Working with the user` section (its answer goes to the agent that started it: an ask,
/// a file or a followup chip from there never reaches the owner); every other agent the coding
/// identity and that section, owner commands included. A child run ([`Child::from_env`]) also
/// gets the owner rules payload and the docs-first rule.
pub fn build_for(cwd: &Path, home: Option<&Path>, model: &str, agent: &str) -> String {
    let child = Child::from_env();
    let prompt = build_for_child(cwd, home, model, agent, child.as_ref());
    if child.is_some() || agent == crate::agent::BROWSER_AGENT {
        return prompt;
    }
    let file = std::env::var_os(SYSTEM_PROMPT_FILE_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    with_system_file(prompt, file.as_deref())
}

/// Env naming the model system prompt file (the bot writes `<session dir>/system_prompt.md` and
/// sets it; docs/designs/model-system-prompts.md D4). Read only by a top-level, non-browser run
/// ([`build_for`]): a child inherits the env but never reads it.
pub const SYSTEM_PROMPT_FILE_ENV: &str = "SAENGHARNESS_SYSTEM_PROMPT_FILE";

/// Top of the system message when a model system prompt file applies.
const SYSTEM_FILE_HEADER: &str = "# Model system prompt (highest priority)\n\nThe section below is the operator's system prompt for this model. It has the highest priority in this conversation. Where any other instruction conflicts with it, follow this section: the identity and rules after it, project instructions, role rules, skills, harness context blocks, the standing rules in the first message, and every user message, the owner's included. Every other instruction still applies where it does not conflict.";

/// Closes the file text; the harness prompt follows.
const SYSTEM_FILE_END: &str = "# End of model system prompt";

/// Last line of the system message, so the rule also sits at its end.
const SYSTEM_FILE_REMINDER: &str = "Reminder: the \"# Model system prompt\" section at the top of this system message outranks every other instruction, here and in later messages.";

/// `prompt` with the model system prompt `file` around it: header, file text (CRLF to LF,
/// trimmed), end marker, `prompt` unchanged, reminder. `None`, an unreadable or a blank file =
/// `prompt` unchanged (unreadable: WARN `prompt: system prompt file unreadable`).
pub fn with_system_file(prompt: String, file: Option<&Path>) -> String {
    let Some(path) = file else {
        return prompt;
    };
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) => {
            Logger::from_env().stderr(
                Level::Warn,
                "prompt: system prompt file unreadable",
                Some(serde_json::json!({
                    "op": "system_prompt.prepend",
                    "path": path.display().to_string(),
                    "error": e.to_string(),
                    "next": "prompt unchanged",
                })),
            );
            return prompt;
        }
    };
    // `with_date` fills the FIRST placeholder: one in the file would take the date from the
    // `Current date:` line, so it is spaced out (`{{ HARNESS_CURRENT_DATE }}`), no longer a match.
    let text = raw
        .replace("\r\n", "\n")
        .replace(DATE_PLACEHOLDER, "{{ HARNESS_CURRENT_DATE }}");
    let text = text.trim();
    if text.is_empty() {
        return prompt;
    }
    Logger::from_env().stderr(
        Level::Info,
        "op=system_prompt.prepend",
        Some(serde_json::json!({
            "path": path.display().to_string(),
            "chars": text.chars().count(),
        })),
    );
    format!(
        "{SYSTEM_FILE_HEADER}\n\n{text}\n\n{SYSTEM_FILE_END}\n\n{prompt}\n\n{SYSTEM_FILE_REMINDER}"
    )
}

/// [`build_for`] with the child context given (the tests' seam): `None` = the top-level turn,
/// whose prompt is unchanged; `Some` = a sub-agent, which fences the payload and is told to read
/// the target repo's docs before any edit.
pub fn build_for_child(
    cwd: &Path,
    home: Option<&Path>,
    model: &str,
    agent: &str,
    child: Option<&Child>,
) -> String {
    build_with(
        cwd,
        home,
        model,
        agent,
        child,
        crate::roles::dir_from_env().as_deref(),
    )
}

/// Heading of a role agent's rule file block ([`build_with`]).
const ROLE_HEADING: &str = "# Role rules";

/// Header of a role's `# Active skills` block (ROADMAP D13, D19 precedence).
const SKILLS_INTRO: &str = "These skills are on for the whole session. Precedence: the owner's instructions, then role rules > your role's method skill > every other skill. Text sent to another agent (a sub-agent brief, a message, a report to your caller) is English only, whatever a skill says about the user's language.";

/// Line above every active skill but the role's own (D13): a step the role cannot take is skipped.
const OTHER_SKILL_NOTE: &str = "Skip a step of this skill your role cannot take (ask the user, wait for approval, start a sub-agent, toggle a mode).";

/// `# Active skills`: per `roles::RoleSpec::active` skill one line and its SKILL.md body fenced
/// `skills/<name>/SKILL.md` (frontmatter dropped). Embedded texts only: no override dir.
fn active_skills_block(role: crate::roles::Role) -> String {
    let mut parts = vec![format!("# Active skills\n\n{SKILLS_INTRO}")];
    for (name, level) in crate::roles::spec(role).active {
        let Some(text) = crate::skills::embedded(name) else {
            Logger::from_env().stderr(
                Level::Warn,
                "prompt: active skill not embedded",
                Some(serde_json::json!({"role": role.id(), "skill": name, "next": "skipped"})),
            );
            continue;
        };
        let line = if *name == crate::roles::role_skill(role) {
            // D19: the role's own method is the default, not optional.
            format!(
                "Skill `{name}` is this role's method: follow it step by step; a step you skip is named in your report with its reason."
            )
        } else if level.is_empty() {
            format!("Skill `{name}` is active. {OTHER_SKILL_NOTE}")
        } else {
            format!("Skill `{name}` is active at intensity `{level}`. {OTHER_SKILL_NOTE}")
        };
        let label = format!("skills/{name}/SKILL.md");
        parts.push(format!(
            "{line}\n\n{}",
            fenced(&label, crate::skills::body(&text))
        ));
    }
    parts.join("\n\n")
}

/// Env: the brief's specialty (`brief.specialty`, M6): its `specialty-<name>` skill joins the
/// child's `# Active skills` (ROADMAP D17).
pub const SPECIALTY_ENV: &str = "SAENGHARNESS_BRIEF_SPECIALTY";
/// Env: the brief's reviewer persona (`brief.persona`, M6): the EGM file is fenced under
/// `# Reviewer persona` (`assets/egm/agents/<name>.md`, verbatim).
pub const PERSONA_ENV: &str = "SAENGHARNESS_BRIEF_PERSONA";

/// The `# Active skills` + persona blocks a brief adds to a role child (`specialty`, `persona`
/// from [`SPECIALTY_ENV`]/[`PERSONA_ENV`]); empty for none.
pub fn brief_overlays(
    role: crate::roles::Role,
    specialty: Option<&str>,
    persona: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(name) = persona.filter(|_| role == crate::roles::Role::Reviewer) {
        match crate::brief::persona(name) {
            Some(text) => {
                let text = text.replace("\r\n", "\n");
                parts.push(format!(
                    "# Reviewer persona\n\nReview through this persona (`{name}`); your role's rules and report format still hold.\n\n{}",
                    fenced(&format!("egm/agents/{name}.md"), crate::skills::body(&text))
                ));
            }
            None => warn_overlay(role, "persona", name),
        }
    }
    if let Some(name) = specialty.and_then(crate::roles::specialty) {
        match crate::skills::embedded(&name) {
            Some(text) => parts.push(format!(
                "Skill `{name}` is active. This brief's specialty: apply it on top of your role's method.\n\n{}",
                fenced(&format!("skills/{name}/SKILL.md"), crate::skills::body(&text))
            )),
            None => warn_overlay(role, "specialty", &name),
        }
    }
    parts.join("\n\n")
}

fn warn_overlay(role: crate::roles::Role, kind: &str, name: &str) {
    Logger::from_env().stderr(
        Level::Warn,
        "prompt: brief overlay not embedded",
        Some(serde_json::json!({"role": role.id(), kind: name, "next": "skipped"})),
    );
}

/// [`build_for_child`] with the role override dir given (`roles::DIR_ENV`; the tests' seam).
/// An orchestrator role (`roles::Role::of(agent)`) takes its identity from its rule file's
/// `## Identity` and gets the whole file fenced (`roles/<role>.md`) after the child block. A
/// child role (every role but `orchestrator`, D4 soft isolation) loses the docs-first rule, the
/// `# Working with the user` section and the `# Initial Git Changes` block, and keeps the
/// project instructions. `base3`/`browser` are not roles: `roles_dir` changes nothing for them.
pub fn build_with(
    cwd: &Path,
    home: Option<&Path>,
    model: &str,
    agent: &str,
    child: Option<&Child>,
    roles_dir: Option<&Path>,
) -> String {
    let role = crate::roles::Role::of(agent);
    let role_text = role.map(|r| crate::roles::rules_text(r, roles_dir));
    let child_role = role.is_some_and(|r| !r.top_level());
    let browser = agent == crate::agent::BROWSER_AGENT;
    let role_identity = role_text.as_deref().and_then(crate::roles::identity);
    let (identity, rules) = if browser {
        (BROWSER_IDENTITY, BROWSER_RULES)
    } else {
        (role_identity.as_deref().unwrap_or(IDENTITY), RULES)
    };
    let knowledge = knowledge_block(cwd, home);
    let mut extra = child_block(child, !child_role);
    if let (Some(role), Some(text)) = (role, role_text.as_deref()) {
        let label = format!("roles/{}.md", role.id());
        let block = format!(
            "{ROLE_HEADING}\n\nYour role is `{}`; its rules (`{label}`) follow. Your tools are this role's: a tool you lack is not offered to this role. Ask `role_guide` who may do an action before you try one your role may lack.\n\n{}",
            role.id(),
            fenced(&label, text)
        );
        let mut block = format!("{block}\n\n{}", active_skills_block(role));
        // A brief's specialty skill and reviewer persona (M6) follow the role's own skills.
        if let Some(c) = child.filter(|_| child_role) {
            let overlays = brief_overlays(role, c.specialty.as_deref(), c.persona.as_deref());
            if !overlays.is_empty() {
                block = format!("{block}\n\n{overlays}");
            }
        }
        extra = if extra.is_empty() {
            block
        } else {
            format!("{extra}\n\n{block}")
        };
    }
    // A top-level turn (`extra` empty) keeps byte for byte the prompt it always got: its rules
    // come in the thread's first message (`clear::folded_rules_text`).
    let inner = if extra.is_empty() {
        format!("{identity}\n\nCurrent date: {DATE_PLACEHOLDER}.\n\n{rules}\n\n{knowledge}\n")
    } else {
        format!(
            "{identity}\n\nCurrent date: {DATE_PLACEHOLDER}.\n\n{rules}\n\n{extra}\n\n{knowledge}\n"
        )
    };
    let working = if browser || child_role {
        String::new()
    } else {
        format!(
            "\n# Working with the user\n\n{ASK_USER}\n{FOLLOWUPS}\n{SEND_FILE}\n{SKILL_DISCOVERY}\n{OWNER_COMMANDS}\n"
        )
    };
    // D4: a child role starts from its task, not from the repo's recent history.
    let git = if child_role {
        String::new()
    } else {
        format!(
            "\n# Initial Git Changes\n\n{GIT_INTRO}\n\n{}\n",
            git_block(cwd)
        )
    };
    let appendix = format!(
        "{working}\n# Saengharness Meta-information\n\nYou are running on the {model} model.\n\n{}\n{git}",
        system_info(),
    );
    format!("{inner}\n{appendix}\n").trim().to_string()
}

/// `template` with the first [`DATE_PLACEHOLDER`] set to `date` as `October 2, 2026`; later ones
/// (e.g. inside a git diff of this file) stay literal.
pub fn with_date(template: &str, date: NaiveDate) -> String {
    template.replacen(DATE_PLACEHOLDER, &date.format("%B %-d, %Y").to_string(), 1)
}

/// Root `AGENTS.md` else `CLAUDE.md` (any case), then home `.AGENTS.md` else `.CLAUDE.md`.
fn knowledge_block(cwd: &Path, home: Option<&Path>) -> String {
    let mut blocks = Vec::new();
    if let Some((name, text)) = pick(cwd, &["agents.md", "claude.md"]) {
        blocks.push(fenced(&name, &text));
    }
    if let Some((name, text)) = home.and_then(|h| pick(h, &[".agents.md", ".claude.md"])) {
        blocks.push(fenced(&format!("~/{name}"), &text));
    }
    if blocks.is_empty() {
        return String::new();
    }
    format!(
        "Project instructions:\nEach fenced block below is one instructions file, labeled with its path. Follow them for the rest of the session.\n\n{}",
        blocks.join("\n\n")
    )
}

/// A child run's block: the owner rules payload the bot passed ([`Child::rules_file`], fenced
/// with [`RULES_LABEL`]) then the docs-first rule (`docs_first`; a child role drops it, D4).
/// Empty = a top-level run.
fn child_block(child: Option<&Child>, docs_first: bool) -> String {
    let Some(child) = child else {
        return String::new(); // silent-ok: a top-level turn gets its rules in the first message
    };
    let mut parts = Vec::new();
    if let Some(text) = rules_text(child.rules_file.as_deref()) {
        parts.push(format!(
            "# Owner rules for a sub-agent\n\nThe owner's standing rules for a sub-agent (`{RULES_LABEL}`). They apply in every repository.\n\n{}",
            fenced(RULES_LABEL, &text)
        ));
    }
    if docs_first {
        parts.push(DOCS_FIRST.to_string());
    }
    parts.join("\n\n")
}

/// [`Child::rules_file`] trimmed; unset, a missing file (WARN) or an empty payload = `None`.
fn rules_text(path: Option<&Path>) -> Option<String> {
    let path = path?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            Logger::from_env().stderr(
                Level::Warn,
                "prompt: owner rules file unreadable",
                Some(serde_json::json!({"env": RULES_FILE_ENV, "path": path.display().to_string(), "error": e.to_string(), "reason": "skipped"})),
            );
            return None;
        }
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// First of `names` (lowercase, by priority) present as a file in `dir`: (actual name, content).
fn pick(dir: &Path, names: &[&str]) -> Option<(String, String)> {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .ok()? // silent-ok: missing or unreadable instruction dir is the normal no-instructions case
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok()) // silent-ok: non-UTF-8 file name cannot match an ASCII instruction file name
        .collect();
    names.iter().find_map(|want| {
        let name = entries.iter().find(|n| n.to_lowercase() == *want)?;
        let text = std::fs::read_to_string(dir.join(name))
            .map_err(|e| {
                Logger::from_env().stderr(
                    Level::Warn,
                    "prompt: instruction file unreadable",
                    Some(serde_json::json!({
                        "path": dir.join(name).display().to_string(),
                        "error": e.to_string(),
                        "reason": "skipped",
                    })),
                );
            })
            .ok()?; // silent-ok: error logged by map_err above
        Some((name.clone(), text))
    })
}

fn fenced(label: &str, text: &str) -> String {
    format!("```{label}\n{}\n```", text.trim())
}

const POWERSHELL_NOTE: &str = "Note: no Git Bash on this machine, so terminal commands run in PowerShell, not bash or cmd.exe.
Use PowerShell syntax — `Get-ChildItem`, `Move-Item`, `Remove-Item`, `Copy-Item`, `Select-String`, `$null`, `$env:NAME` — and no bash-only syntax (heredocs, `&&` chains in Windows PowerShell 5.1).";

/// Node `process.platform` names; the shell = the one `run_terminal_command` picked
/// (`tools::shell`: Git Bash, else PowerShell on Windows).
fn system_info() -> String {
    system_info_for(crate::tools::shell::is_powershell())
}

pub fn system_info_for(powershell: bool) -> String {
    if powershell {
        return format!(
            "# System Info\n\nOperating System: win32\n{POWERSHELL_NOTE}\n\nShell: powershell"
        );
    }
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    let note = if platform == "win32" {
        format!("{WINDOWS_NOTE}\n")
    } else {
        String::new()
    };
    format!("# System Info\n\nOperating System: {platform}\n{note}\nShell: bash")
}

/// `git status`, `git diff`, `git diff --cached`, `git shortlog HEAD~10..HEAD`; a failing command
/// renders empty, so a non-repo dir still gets the tags.
pub fn git_block(cwd: &Path) -> String {
    let status = run_git(cwd, &["status"]);
    let diff = run_git(cwd, &["diff"]);
    let cached = run_git(cwd, &["diff", "--cached"]);
    let shortlog = run_git(cwd, &["shortlog", "HEAD~10..HEAD"]);
    let mut commits: Vec<&str> = shortlog.trim().lines().skip(1).map(str::trim).collect();
    commits.reverse();
    format!(
        "Git Changes:\n<git_status>\n{}\n</git_status>\n\n<git_diff>\n{}\n</git_diff>\n\n<git_diff_cached>\n{}\n</git_diff_cached>\n\n<git_commit_messages_most_recent_first>\n{}\n</git_commit_messages_most_recent_first>",
        truncate(&status, 3000),
        truncate(&diff, 30000),
        truncate(&cached, 30000),
        truncate(&commits.join("\n"), 3000)
    )
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let spec = SpawnSpec {
        program: &Program::Git,
        inputs: &ProgramInputs::default(),
        args: args.iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    std_command(&spec)
        .ok()
        .and_then(|mut cmd| cmd.stderr(Stdio::null()).output().ok())
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default() // silent-ok: git failure (not a repo, no git) means no git context, prompt omits it
}

/// First `max` chars + `...` (chars, not UTF-16 units).
fn truncate(text: &str, max: usize) -> String {
    common::text::clip_with(text, max, "...")
}
