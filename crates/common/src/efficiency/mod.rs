//! Tool-output compaction (docs/efficiency.md, design docs/designs/token-efficiency.md).
//!
//! Pure and deterministic: no I/O, no clock, no randomness, no global state. The harness wires it
//! in; the caller writes `Output::elided.full` to the path the marker names.
//!
//! Stages run in order Normalize, Filter, LineCap, Collapse, Elide. A stage whose result fails its guard
//! is skipped and the pipeline continues with the previous text.

pub mod collapse;
pub mod elide;
pub mod filters;
pub mod linecap;
pub mod normalize;

use sha2::{Digest, Sha256};

/// How a tool's output may be touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolClass {
    /// Shell output: every stage.
    Exec,
    /// `path:line:` hit lists: ANSI strip and a prefix-only elide.
    Search,
    /// Fetched pages and web search hits.
    Web,
    /// Host / MCP tools returning JSON or logs.
    Mcp,
    /// File or symbol source text and tools whose output is an instruction: never touched.
    Exact,
    /// Unknown tool: ANSI strip only.
    Other,
}

impl ToolClass {
    /// Class of a tool by name. MCP tools arrive as `<server>__<tool>`; the part after the last
    /// `__` names the tool. Only the host bundles (`craft__*`, `rust__*`, `roblox__*`,
    /// `computer__*`, `repo-memory__mem_search`) are Mcp; any other `<server>__<tool>` is Other
    /// (free-form text such as a sub-agent's answer must never be cut).
    pub fn of(name: &str) -> Self {
        let base = name.rsplit("__").next().unwrap_or(name);
        match base {
            "run_terminal_command" | "task_output" => Self::Exec,
            "code_search" | "glob" => Self::Search,
            "read_url" | "web_search" => Self::Web,
            "read_files" | "write_file" | "str_replace" | "agent" | "send_message" | "ask_user"
            | "outline" | "unfold" => Self::Exact,
            "craft_find" | "craft_schema" | "craft_call" | "computer_use" => Self::Mcp,
            _ => match name.split_once("__") {
                Some(("craft" | "rust" | "roblox" | "computer", _))
                | Some(("repo-memory", "mem_search")) => Self::Mcp,
                _ => Self::Other,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub normalize: bool,
    pub collapse: bool,
    /// Per-command filters (Exec with a known `command`; docs/efficiency.md#filters).
    pub filters: bool,
    /// Elide only text above this many tokens; 0 = never.
    pub elide_tokens: usize,
    pub head_lines: usize,
    pub tail_lines: usize,
    pub needle_lines: usize,
    /// Exec / Search: cut each line above this many chars (`linecap`); 0 = never.
    pub line_chars: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            normalize: true,
            collapse: true,
            filters: true,
            elide_tokens: 4000,
            head_lines: 40,
            tail_lines: 30,
            needle_lines: 40,
            line_chars: 2000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Input<'a> {
    pub tool: &'a str,
    pub class: ToolClass,
    pub command: Option<&'a str>,
    pub text: &'a str,
    /// Display path of the stash dir; `None` = no recovery handle, so no Elide stage.
    pub stash_dir: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Normalize,
    /// A command filter; the payload is its stage label, `filter:<name>`.
    Filter(&'static str),
    LineCap,
    Collapse,
    Elide,
}

/// Token counts around one kept stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageReport {
    pub stage: Stage,
    pub before: usize,
    pub after: usize,
}

/// The raw text a marker points at; the caller stores `full` at `<stash_dir>/<hash12>.log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elided {
    pub full: String,
    pub hash12: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub text: String,
    pub stages: Vec<StageReport>,
    pub elided: Option<Elided>,
}

/// Neither tokens nor bytes grew.
pub fn never_worse(before: &str, after: &str, tokens: &dyn Fn(&str) -> usize) -> bool {
    tokens(after) <= tokens(before) && after.len() <= before.len()
}

/// At least 10% fewer tokens (integer math: `after * 10 <= before * 9`).
pub fn pays(before: usize, after: usize) -> bool {
    after * 10 <= before * 9
}

/// Every needle line of `before` is a line of `after`, or `after` carries a stash marker whose
/// `K more error lines in the stash` covers every missing one.
pub fn needles_survive(before: &str, after: &str) -> bool {
    let have: std::collections::HashSet<&str> = after.lines().collect();
    let missing = before
        .lines()
        .filter(|l| elide::is_needle(l) && !have.contains(l))
        .count();
    missing == 0 || missing <= elide::marker_more_errors(after)
}

fn hash12(raw: &str) -> String {
    let hex = format!("{:x}", Sha256::digest(raw.as_bytes()));
    hex[..12].to_owned()
}

/// Pure, deterministic. `tokens` is the caller's counter.
///
/// Stage order: Normalize, Filter, Collapse, Elide.
pub fn compact(input: &Input, cfg: &Config, tokens: &dyn Fn(&str) -> usize) -> Output {
    let class = input.class;
    let mut text = input.text.to_owned();
    let mut stages = Vec::new();
    let mut elided = None;
    if class == ToolClass::Exact {
        return Output {
            text,
            stages,
            elided,
        };
    }
    let mut keep = |stage: Stage, text: &mut String, cand: String, ok: bool| {
        if ok {
            stages.push(StageReport {
                stage,
                before: tokens(text),
                after: tokens(&cand),
            });
            *text = cand;
        }
    };
    if cfg.normalize {
        let cand = normalize::normalize(class, &text);
        let ok = cand != text && never_worse(&text, &cand, tokens);
        keep(Stage::Normalize, &mut text, cand, ok);
    }
    // A command filter (Exec with a `command`). Lossy = the raw text goes to the stash and the
    // filter's marker names it, the same file Elide would name. A marker already in the text
    // means a filter ran before: never filter twice.
    let command = input
        .command
        .filter(|_| class == ToolClass::Exec && cfg.filters);
    if let Some(command) = command
        && !filters::has_marker(&text)
        && let Some(cand) = filters::run(command, &text, input.stash_dir, &hash12(input.text))
    {
        let ok = never_worse(&text, &cand.text, tokens)
            && pays(tokens(&text), tokens(&cand.text))
            && (cand.vcs || needles_survive(&text, &cand.text));
        if ok && cand.lossy {
            elided = Some(Elided {
                full: input.text.to_owned(),
                hash12: hash12(input.text),
            });
        }
        keep(Stage::Filter(cand.label), &mut text, cand.text, ok);
    }
    // Exec / Search: one very long line (minified JS, JSON blob) cut to `line_chars`. After the
    // filters (they match whole lines), before Collapse / Elide (they count the shorter text).
    if cfg.line_chars > 0 && matches!(class, ToolClass::Exec | ToolClass::Search) {
        let cand = linecap::cap_lines(&text, cfg.line_chars);
        let ok = cand != text && never_worse(&text, &cand, tokens);
        keep(Stage::LineCap, &mut text, cand, ok);
    }
    // An elided text is final: collapsing the needle lines elide kept next to each other would
    // change it on a second pass.
    if cfg.collapse
        && matches!(class, ToolClass::Exec | ToolClass::Mcp | ToolClass::Web)
        && !elide::has_marker(&text)
    {
        let cand = collapse::collapse(&text);
        let ok =
            cand != text && never_worse(&text, &cand, tokens) && pays(tokens(&text), tokens(&cand));
        keep(Stage::Collapse, &mut text, cand, ok);
    }
    let elidable = matches!(class, ToolClass::Exec | ToolClass::Mcp | ToolClass::Search);
    if let (true, true, Some(dir)) = (elidable, cfg.elide_tokens > 0, input.stash_dir)
        && tokens(&text) > cfg.elide_tokens
    {
        let hash = hash12(input.text);
        // D3 holds whatever `cfg.filters` is: read the raw command, not the filter gate.
        let vcs = class == ToolClass::Exec && input.command.is_some_and(filters::is_vcs);
        let paged =
            class == ToolClass::Exec && input.command.is_some_and(filters::has_diff_or_show);
        if let Some(cand) = elide::elide(&text, class, vcs, paged, cfg, dir, &hash, tokens) {
            let ok = never_worse(&text, &cand, tokens)
                && pays(tokens(&text), tokens(&cand))
                && (vcs || needles_survive(&text, &cand));
            if ok {
                elided = Some(Elided {
                    full: input.text.to_owned(),
                    hash12: hash,
                });
            }
            keep(Stage::Elide, &mut text, cand, ok);
        }
    }
    if let Some(command) = command
        && let Some(note) = filters::cargo::zero_tests_note(command, &text)
    {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(note);
        text.push('\n');
    }
    Output {
        text,
        stages,
        elided,
    }
}
