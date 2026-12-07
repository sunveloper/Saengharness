//! Multi-item requests (owner 2026-11-16, gate B): a prompt that enumerates several tasks
//! (`1.` `2.` / `A.` `B.` / `ก.` `ข.` / `ข้อ 1`) gets a per-turn planning block appended, so the
//! backend triages the items (easy and important first), runs the independent ones in parallel
//! sub-agents on their own branches, and merges them itself. A per-turn block, not only a rule:
//! the owner saw the backends forget a standing rule on long jobs. Rules: docs/multi-item.md.

use common::config::keys::{self, BoolKey};

/// The setting: `[saengharness] multi_item_plan` (default on).
pub const KEY: BoolKey = keys::SAENGHARNESS_MULTI_ITEM_PLAN;

/// The block header; `session::transcript::INJECTED_BLOCK_HEADERS` strips it from the stored
/// prompt like every other appended block.
pub const HEADER: &str = "[Multi-item request";

/// Fewest enumerated items that make a prompt multi-item.
pub const MIN_ITEMS: usize = 2;

/// Where `n` is the item count; `orchestrator` = the turn runs the orchestrator role
/// ([`crate::orchestrator::Mode`]), whose children take a `brief`. English only: a prompt to a
/// backend never follows the UI language ([i18n](../../docs/i18n.md#prompts-to-backends)).
pub fn block(n: usize, orchestrator: bool) -> String {
    block_at(n, orchestrator, false)
}

/// [`block`] for the thread's resolved workspace (`thread_settings::workspace`): `in_place` =
/// items run one editor at a time in the shared tree, read-only items beside it (P5).
pub fn block_at(n: usize, orchestrator: bool, in_place: bool) -> String {
    let (parallel, integrate) = match (orchestrator, in_place) {
        (true, false) => (ORCHESTRATOR_PARALLEL, ORCHESTRATOR_INTEGRATE),
        (true, true) => (ORCHESTRATOR_IN_PLACE, ORCHESTRATOR_INTEGRATE_IN_PLACE),
        (false, false) => (DIRECT_PARALLEL, DIRECT_INTEGRATE),
        (false, true) => (DIRECT_IN_PLACE, DIRECT_INTEGRATE_IN_PLACE),
    };
    format!(
        "{HEADER} ({n} items; do not recount) — Overrides all prior ordering rules]\n\
         0. Fast-path: If tiny/unsplittable (e.g., two 1-line edits), output `single-pass` and \
         execute directly.\n\
         1. Triage (before any edit): Output 1 line per item:\n\
         \x20\x20\x20`<id>: size S|M|L, priority P1|P2|P3, parallel yes|no (<touched_files>)`\n\
         \x20\x20\x20- P1 = blocker; P3 = nice-to-have.\n\
         \x20\x20\x20- Read-only (investigate/review/measure): execute directly (no sub-agent, no \
         worktree).\n\
         \x20\x20\x20- Owner `!` commands (`!goal`, `!browser`, `!auto`): do not execute; list for \
         owner.\n\
         2. Execution Order: Sort by Priority (P1>P2>P3), then Size (S>M>L). Ignore owner \
         numbering or \"easiest first\".\n\
         \x20\x20\x20- Needs owner input: gate immediately; continue other items.\n\
         \x20\x20\x20- Shared exclusive resource (checkout/device/emulator/server) or common \
         blocker: mark `parallel no`, state dependency chain, execute serially.\n\
         {parallel}\n\
         {integrate}\n\
         5. Final Report (use owner's numbering):\n\
         \x20\x20\x20- Format: `<id>: done | partial (branch, last_sha, resume_cmd) | skipped \
         (reason)`\n\
         \x20\x20\x20- Account for all {n} items; explicitly state any unfinished item."
    )
}

/// Step 3 of a direct turn: sub-agents told the item in a free prompt, each in its own worktree.
const DIRECT_PARALLEL: &str = "3. Parallel: `parallel yes` items (disjoint files, no shared state) run \
     simultaneously.\n\
     \x20\x20\x20- One sub-agent per item (`agent` with `run_in_background`, or the repo's own \
     mechanism); tell each item, files, test, branch.\n\
     \x20\x20\x20- CRITICAL in git repo: own worktree + branch, never in your working tree and never \
     on main: `git worktree add <dir> -b <branch> HEAD` (names per the repo's rules), then \
     `agent {cwd: \"<dir>\"}`. Bare call refused.\n\
     \x20\x20\x20- Reader: `agent {read_only: true}`.\n\
     \x20\x20\x20- Outside git: each edits only its own files. Never two agents on one file.\n\
     \x20\x20\x20- Items marked `parallel no` you do yourself, in order.";

/// Step 3 of a direct in-place turn (thread-settings P5): no worktree, one editor at a time.
const DIRECT_IN_PLACE: &str = "3. Parallel (in-place workspace): items run one editor at a time \
     in the shared tree; read-only items may run beside it.\n\
     \x20\x20\x20- Editor: a bare `agent` call (no `cwd`, no worktree), one at a time; tell \
     item, files, test.\n\
     \x20\x20\x20- Reader: `agent {read_only: true}`, any number beside the editor.\n\
     \x20\x20\x20- Never two agents on one file.";

/// Step 4 of a direct in-place turn: nothing to merge.
const DIRECT_INTEGRATE_IN_PLACE: &str = "4. You are the integrator:\n\
     \x20\x20\x20- Wait; review each diff briefly (does item, tests present and run, nothing outside \
     its files).\n\
     \x20\x20\x20- Nothing to merge: run project check once on the tree; fix or send back red.\n\
     \x20\x20\x20- One batched doc pass at the end is fine.";

/// Step 3 of an orchestrator in-place turn (P5): coders run one at a time in the shared tree.
const ORCHESTRATOR_IN_PLACE: &str = "3. Parallel (in-place workspace): first \
     `notebook {action: \"plan\", items: [{id: \"W1\", title, scope: [<write globs>], acceptance: \
     [<ids>]}]}`.\n\
     \x20\x20\x20- Workspace rule: items run one editor at a time in the shared tree; read-only \
     items may run beside it. Each child gets a `brief`, never a free `prompt`.\n\
     \x20\x20\x20- Change: `agent {agent: \"coder\", brief: {work_item: \"W1\", kind: \"new\", goal, \
     files: {read, write}, acceptance: [{id, criterion, verify}], report: {required}}}` (no \
     `cwd`, no worktree).\n\
     \x20\x20\x20- Investigation: `agent {agent: \"scout\", read_only: true, brief: {work_item, kind: \
     \"investigate\", goal, ...}}`.\n\
     \x20\x20\x20- Never two agents on one file: `files.write` scopes may not overlap.";

/// Step 4 of an orchestrator in-place turn: review, no `merge_branch`/`merge_main`.
const ORCHESTRATOR_INTEGRATE_IN_PLACE: &str = "4. You are the integrator:\n\
     \x20\x20\x20- Wait; read each result's `attestation` block.\n\
     \x20\x20\x20- Each finished item to a `reviewer` brief (`kind: \"review\"`) in the shared tree; \
     failed review back to same coder with `send_message`.\n\
     \x20\x20\x20- Record with `notebook {action: \"verdict\"}`; the changes are already in the tree: \
     no `merge_branch`/`merge_main`; commit at handover per the repo's rules.\n\
     \x20\x20\x20- One batched doc pass at the end is fine.";

/// Step 4 of a direct turn: this agent merges and checks.
const DIRECT_INTEGRATE: &str = "4. You are the integrator:\n\
     \x20\x20\x20- Wait; review each diff briefly (does item, tests present and run, nothing outside \
     its files).\n\
     \x20\x20\x20- Merge branches `--no-ff`; run project check once on merged tree; fix or send back \
     red.\n\
     \x20\x20\x20- One batched doc pass at the end is fine.";

/// Step 3 of an orchestrator turn (O.M7b): role children take a `brief` ([guard: brief] refuses
/// a free prompt and a base3 child), the plan goes to the Notebook first.
const ORCHESTRATOR_PARALLEL: &str = "3. Parallel: first \
     `notebook {action: \"plan\", items: [{id: \"W1\", title, scope: [<write globs>], acceptance: \
     [<ids>]}]}`.\n\
     \x20\x20\x20- `parallel yes` (disjoint files, no shared state): one role sub-agent per item with `run_in_background`, each given a \
     `brief`, never a free `prompt`.\n\
     \x20\x20\x20- Change: coder in own worktree + branch, never in your working tree and never on \
     main: `git worktree add <dir> -b <branch> HEAD` (names per the repo's rules), then `agent {agent: \"coder\", cwd: \"<dir>\", \
     brief: {work_item: \"W1\", kind: \"new\", goal, files: {read, write}, acceptance: [{id, \
     criterion, verify}], report: {required}}}`.\n\
     \x20\x20\x20- Investigation: `agent {agent: \"scout\", read_only: true, brief: {work_item, kind: \
     \"investigate\", goal, ...}}`.\n\
     \x20\x20\x20- Never two agents on one file: `files.write` scopes may not overlap.\n\
     \x20\x20\x20- Items marked `parallel no` go to one coder, briefed in order.";

/// Step 4 of an orchestrator turn: review through a reviewer child, the verdict in the Notebook;
/// a source merge is a shell write the orchestrator may not run (`merge_branch`, then `merge_main`).
const ORCHESTRATOR_INTEGRATE: &str = "4. You are the integrator:\n\
     \x20\x20\x20- Wait; read each result's `attestation` block.\n\
     \x20\x20\x20- Each finished item to a `reviewer` brief (`kind: \"review\"`); failed review back \
     to same coder: `send_message {to: \"<coder>\", brief: {work_item, kind: \"revision\", \
     revision: {of_report, defects}, ...}}`.\n\
     \x20\x20\x20- Record with `notebook {action: \"verdict\"}`; report: name each accepted branch \
     with reviewer verdict and evidence ids.\n\
     \x20\x20\x20- Merge accepted with `merge_branch`; after drift review `merge_main` brings your \
     branch into main (no shell merge or push).\n\
     \x20\x20\x20- One batched doc pass at the end is fine.";

/// The number of enumerated items in `prompt`, or `None` under [`MIN_ITEMS`].
///
/// An item = a line (outside ``` fences) starting with an ordered marker: `1.` `1)` `(1)`
/// `1:`, `A.` `a)` `(B)`, Thai `ก.` `ข.`, or `ข้อ 1`. Markers must count up from the first
/// value (1, A, a, ก) in order, so a version number (`v1.2`), a lone `2.`, or a prose
/// line ending in a number never counts, and a list the owner restarts (`1. 2. 1. 2.`) counts
/// its longest run. Counting stops at the first `## Attachment: <name>` line: everything after
/// it is file content, not the owner's words.
pub fn detect(prompt: &str) -> Option<usize> {
    let mut best = 0usize;
    let mut run: Vec<Marker> = Vec::new();
    let mut in_fence = false;
    for raw in prompt.lines() {
        let line = raw.trim_start();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // attachments::prompt puts the owner's text first; all that follows is file content.
        if line.starts_with("## Attachment:") {
            break;
        }
        let Some(marker) = marker(line) else {
            continue;
        };
        match run.last() {
            Some(last) if last.follows(&marker) => run.push(marker),
            _ => {
                best = best.max(run.len());
                run = if marker.is_first() {
                    vec![marker]
                } else {
                    Vec::new()
                };
            }
        }
    }
    best = best.max(run.len());
    (best >= MIN_ITEMS).then_some(best)
}

/// One ordered marker: its sequence and position (1-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Marker {
    seq: Seq,
    pos: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seq {
    Digit,
    Upper,
    Lower,
    Thai,
}

/// Thai consonants in dictionary order, the Thai list alphabet (ก ข ค ง จ ฉ ...).
// lang-ok: matcher of Thai list markers the owner types; never Discord text
const THAI: &str = "กขคงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรลวศษสหฬอฮ";

impl Marker {
    fn is_first(&self) -> bool {
        self.pos == 1
    }

    fn follows(&self, next: &Marker) -> bool {
        self.seq == next.seq && next.pos == self.pos + 1
    }
}

/// The marker a trimmed line starts with, if any.
fn marker(line: &str) -> Option<Marker> {
    let (body, parenthesised) = match line.strip_prefix('(') {
        Some(rest) => (rest, true),
        None => (line, false),
    };
    // `ข้อ 1` / `ข้อ 1.` / `ข้อที่ 1` (Thai "item 1").
    if let Some(rest) = body
        // lang-ok: matcher of the Thai "item N" prefix the owner types; never Discord text
        .strip_prefix("ข้อที่")
        // lang-ok: matcher of the Thai "item N" prefix the owner types; never Discord text
        .or_else(|| body.strip_prefix("ข้อ"))
        .map(str::trim_start)
        && let Some((pos, rest)) = leading_number(rest)
        && (rest.is_empty() || rest.starts_with([' ', '\t', '.', ':', ')']))
    {
        return Some(Marker {
            seq: Seq::Digit,
            pos,
        });
    }
    let (marker, rest) = if let Some((pos, rest)) = leading_number(body) {
        (
            Marker {
                seq: Seq::Digit,
                pos,
            },
            rest,
        )
    } else {
        let mut chars = body.chars();
        let c = chars.next()?;
        let rest = chars.as_str();
        let marker = if c.is_ascii_uppercase() {
            Marker {
                seq: Seq::Upper,
                pos: (c as u32 - 'A' as u32) + 1,
            }
        } else if c.is_ascii_lowercase() {
            Marker {
                seq: Seq::Lower,
                pos: (c as u32 - 'a' as u32) + 1,
            }
        } else {
            let i = THAI.chars().position(|t| t == c)?;
            Marker {
                seq: Seq::Thai,
                pos: i as u32 + 1,
            }
        };
        (marker, rest)
    };
    // The delimiter after the marker: `)` closes a parenthesised one; `.`, `)`, `:` otherwise.
    // `1.2` (a version, a decimal) and `1.rs` are no items: a space or end of line must follow.
    let delimiter = rest.chars().next()?;
    let after = &rest[delimiter.len_utf8()..];
    let closes = if parenthesised {
        delimiter == ')'
    } else {
        matches!(delimiter, '.' | ')' | ':')
    };
    if !closes || !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    // A letter marker needs text after it: `A.` alone or `a. ` at a line end is noise either
    // way, but `I.` in prose ("I. think") is rare enough; digits are what the owner uses.
    Some(marker)
}

/// A leading 1..=3 digit number under 1000 and the rest of the line.
fn leading_number(s: &str) -> Option<(u32, &str)> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    // silent-ok: at most 3 ASCII digits always parse; a `None` here is unreachable
    let pos: u32 = digits.parse().ok()?;
    (pos >= 1).then_some((pos, &s[digits.len()..]))
}

/// Owner phrases (2026-11-29, set A) ordering sequential work; compared after removing all
/// whitespace. The first [`NEGATABLE`] are positive ("in order"): `ไม่`/`ไม่ต้อง` before one voids it.
pub const SEQUENTIAL_TH: [&str; 11] = [
    "ทำตามลำดับ",     // lang-ok: matcher of an owner phrase, never Discord text
    "ทำเรียงตามลำดับ", // lang-ok: matcher of an owner phrase, never Discord text
    "ทีละข้อ",         // lang-ok: matcher of an owner phrase, never Discord text
    "ห้ามขนาน",       // lang-ok: matcher of an owner phrase, never Discord text
    "ห้ามทำขนาน",     // lang-ok: matcher of an owner phrase, never Discord text
    "ห้ามรันขนาน",     // lang-ok: matcher of an owner phrase, never Discord text
    "ไม่ต้องขนาน",     // lang-ok: matcher of an owner phrase, never Discord text
    "ไม่ต้องทำขนาน",   // lang-ok: matcher of an owner phrase, never Discord text
    "อย่าขนาน",       // lang-ok: matcher of an owner phrase, never Discord text
    "อย่าทำขนาน",     // lang-ok: matcher of an owner phrase, never Discord text
    "ไม่ขนาน",        // lang-ok: matcher of an owner phrase, never Discord text
];

/// How many leading [`SEQUENTIAL_TH`] entries a preceding `ไม่`/`ไม่ต้อง` negates.
const NEGATABLE: usize = 3;

/// English phrases ordering sequential work: case-insensitive, whitespace runs = one space, U+2019
/// = `'`, whole words only. `in order` is left out on purpose (`in order to`).
pub const SEQUENTIAL_EN: [&str; 5] = [
    "one at a time",
    "sequentially",
    "no parallel",
    "do not parallelize",
    "don't parallelize",
];

/// The [`SEQUENTIAL_TH`] / [`SEQUENTIAL_EN`] phrase found in `owner_words` (the prompt without
/// injected blocks), skipping ``` fences like [`detect`]; `None` when the owner gave no such order.
pub fn sequential_order(owner_words: &str) -> Option<&'static str> {
    let mut text = String::new();
    let mut in_fence = false;
    for line in owner_words.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            text.push_str(line);
            text.push('\n');
        }
    }
    let thai: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let thai_hit = SEQUENTIAL_TH.iter().enumerate().find(|(i, phrase)| {
        thai.match_indices(**phrase).any(|(at, _)| {
            let before = &thai[..at];
            // lang-ok: matcher of the Thai negation prefixes the owner types; never Discord text
            *i >= NEGATABLE || !(before.ends_with("ไม่ต้อง") || before.ends_with("ไม่"))
        })
    });
    if let Some((_, phrase)) = thai_hit {
        return Some(phrase);
    }
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    let english = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    SEQUENTIAL_EN
        .iter()
        .find(|phrase| {
            english.match_indices(**phrase).any(|(at, _)| {
                let before = english[..at].chars().next_back();
                let after = english[at + phrase.len()..].chars().next();
                !before.is_some_and(char::is_alphanumeric)
                    && !after.is_some_and(char::is_alphanumeric)
            })
        })
        .copied()
}

/// `prompt` plus [`block`] when the setting is on and [`detect`] finds items and the owner did
/// not order sequential work ([`sequential_order`]); else `prompt`.
pub fn maybe_inject(prompt: &str, enabled: bool, orchestrator: bool) -> String {
    maybe_inject_at(prompt, enabled, orchestrator, false)
}

/// [`maybe_inject`] with the thread's workspace ([`block_at`]).
pub fn maybe_inject_at(prompt: &str, enabled: bool, orchestrator: bool, in_place: bool) -> String {
    if !enabled {
        return prompt.to_owned();
    }
    if crate::self_repair::is_repair_turn(prompt) {
        tracing::info!(reason = "self-repair", "multi-item: block skipped");
        return prompt.to_owned();
    }
    match detect(prompt) {
        Some(n) => {
            let owner_words = crate::session::transcript::strip_injected_blocks(prompt);
            if let Some(phrase) = sequential_order(owner_words) {
                tracing::info!(
                    items = n,
                    phrase,
                    "multi-item: block skipped (owner ordered sequential work)"
                );
                return prompt.to_owned();
            }
            tracing::info!(
                items = n,
                orchestrator,
                in_place,
                "multi-item: planning block injected"
            );
            format!("{prompt}\n\n{}", block_at(n, orchestrator, in_place))
        }
        None => prompt.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_turn_gets_no_block() {
        let packet = crate::self_repair::build_packet("x", Default::default());
        let prompt = crate::self_repair::repair_prompt(&packet);
        assert!(detect(&prompt).is_some(), "fixture must hold a list");
        assert_eq!(maybe_inject(&prompt, true, false), prompt);
    }

    #[test]
    fn attachment_sections_are_not_owner_items() {
        let att = "## Attachment: a.md\n1. x\n2. y\n3. z";
        assert_eq!(detect(&format!("do it in order\n\n{att}")), None);
    }

    #[test]
    fn numbered_lines_after_the_first_attachment_header_never_count() {
        let att = "## Attachment: a.md\nintro\n\n1. x\n2. y\n\n3. z";
        assert_eq!(detect(&format!("do it in order\n\n{att}")), None);
        assert_eq!(detect(&format!("1. fix\n2. test\n\n{att}")), Some(2));
    }

    #[test]
    fn numbered_lettered_and_thai_lists_count_their_items() {
        assert_eq!(detect("do these\n1. fix a\n2. fix b\n3. docs"), Some(3));
        assert_eq!(detect("A. one\nB. two"), Some(2));
        assert_eq!(detect("a) one\nb) two\nc) three"), Some(3));
        assert_eq!(detect("(1) one\n(2) two"), Some(2));
        assert_eq!(detect("ก. หนึ่ง\nข. สอง"), Some(2));
        assert_eq!(detect("ข้อ 1 ทำนี่\nข้อ 2 ทำนั่น"), Some(2));
        assert_eq!(detect("1: alpha\n2: beta"), Some(2));
        assert_eq!(detect("  1. indented\n  2. list"), Some(2));
    }

    #[test]
    fn versions_lone_numbers_prose_and_code_fences_are_not_items() {
        assert_eq!(detect("bump to 1.2 then 2.0"), None);
        assert_eq!(detect("1. only one item"), None);
        assert_eq!(detect("2. starts at two\n3. three"), None);
        assert_eq!(detect("1.rs\n2.rs"), None);
        assert_eq!(detect("```\n1. in code\n2. in code\n```\nfix it"), None);
        assert_eq!(detect("1. one\n3. skipped two"), None);
        assert_eq!(detect("the 1. thing and 2. thing"), None);
        assert_eq!(detect(""), None);
    }

    #[test]
    fn a_restarted_list_counts_its_longest_run() {
        assert_eq!(detect("1. a\n2. b\n1. c\n2. d\n3. e"), Some(3));
    }

    #[test]
    fn the_block_names_the_count_and_the_five_steps() {
        let b = block(4, false);
        assert!(
            b.starts_with("[Multi-item request (4 items; do not recount) — Overrides all prior ordering rules]\n0. Fast-path"),
            "{b}"
        );
        for step in [
            "1. Triage",
            "2. Execution Order",
            "3. Parallel",
            "4. You are the integrator",
            "5. Final Report",
        ] {
            assert!(b.contains(step), "{step} missing");
        }
        assert!(!b.contains("ครับ"));
        // The worktree rule (owner 2026-11-16, gate A): the live copy names the tool's fields.
        for rule in [
            "git worktree add <dir> -b <branch> HEAD",
            "agent {cwd: \"<dir>\"}",
            "agent {read_only: true}",
            "never in your working tree and never on main",
        ] {
            assert!(b.contains(rule), "{rule} missing: {b}");
        }
    }

    /// Feedback theme 7 (docs/llm-feedback-triage.md, 10 rows / 4 models / 4 repos): the block
    /// names the cases the ceremony does not fit and what an honest partial is.
    #[test]
    fn the_block_covers_read_only_shared_blockers_owner_commands_partials_and_the_count() {
        let b = block(3, false);
        for clause in [
            // The count is the detected enumeration, not a re-count of the prose (#7: 6 for 4).
            "(3 items; do not recount)",
            "Account for all 3 items; explicitly state any unfinished item",
            // Owner template 2026-12-04: tiny requests skip the ceremony.
            "0. Fast-path: If tiny/unsplittable (e.g., two 1-line edits), output `single-pass`",
            // L#30: an investigation item gets no sub-agent.
            "Read-only (investigate/review/measure): execute directly (no sub-agent, no worktree)",
            // #13 #22 #32 L#34 L#45: one checkout, one device, one blocker = serial.
            "Shared exclusive resource (checkout/device/emulator/server) or common blocker: mark \
             `parallel no`, state dependency chain, execute serially",
            // L#36: `!goal` / `!browser` are the owner's, not the model's.
            "Owner `!` commands (`!goal`, `!browser`, `!auto`): do not execute; list for owner",
            // L#35: an hour-long item ends honestly.
            "partial (branch, last_sha, resume_cmd)",
            // L#46: one doc pass at the end.
            "One batched doc pass at the end is fine",
            // #13: say once which ordering wins.
            "Ignore owner numbering or \"easiest first\"",
        ] {
            assert!(b.contains(clause), "{clause} missing: {b}");
        }
        assert!(b.len() < 2700, "block grew past the budget: {}", b.len());
    }

    #[test]
    fn inject_appends_once_and_respects_the_switch() {
        let prompt = "1. a\n2. b";
        let out = maybe_inject(prompt, true, false);
        assert!(out.starts_with(prompt));
        assert_eq!(out.matches(HEADER).count(), 1);
        assert_eq!(maybe_inject(prompt, false, false), prompt);
        assert_eq!(
            maybe_inject("just one thing", true, false),
            "just one thing"
        );
        // An orchestrator turn gets the brief form (O.M7b).
        assert_eq!(
            maybe_inject(prompt, true, true),
            format!("{prompt}\n\n{}", block(2, true))
        );
    }

    /// O.M7b: an orchestrator turn's children are role sub-agents with a `brief` (the brief guard
    /// refuses a free prompt and a base3 child), the orchestrator writes no source itself, and it
    /// merges branches into its own work branch only. Steps 1, 2 and 5 stay the same.
    #[test]
    fn an_orchestrator_turn_gets_the_brief_form_of_the_parallel_and_integrate_steps() {
        let direct = block(3, false);
        let b = block(3, true);
        for clause in [
            "agent {agent: \"coder\", cwd: \"<dir>\", brief: {work_item",
            "agent {agent: \"scout\", read_only: true, brief: {work_item",
            "notebook {action: \"plan\"",
            "never a free `prompt`",
            "a `reviewer` brief",
            "Items marked `parallel no` go to one coder, briefed in order",
            "name each accepted branch",
            "`merge_main` brings your branch into main (no shell merge or push)",
        ] {
            assert!(b.contains(clause), "{clause} missing: {b}");
        }
        assert!(!b.contains("not yours to run"), "{b}");
        for gone in [
            "agent {cwd: \"<dir>\"}",
            "Items marked `parallel no` you do yourself",
        ] {
            assert!(direct.contains(gone), "direct keeps {gone}");
            assert!(
                !b.contains(gone),
                "{gone} left in the orchestrator form: {b}"
            );
        }
        // Steps 0-2 (everything before step 3) and step 5 (the tail) are identical.
        let head = |s: &str| s[..s.find("3. Parallel").unwrap()].to_owned();
        let tail = |s: &str| s[s.find("5. Final Report").unwrap()..].to_owned();
        assert_eq!(head(&b), head(&direct), "steps 0-2 differ");
        assert_eq!(tail(&b), tail(&direct), "step 5 differs");
        assert!(
            b.starts_with("[Multi-item request (3 items; do not recount)"),
            "{b}"
        );
        assert!(b.len() < 2900, "block grew past the budget: {}", b.len());
    }

    /// Thread-settings P5: in place, the worktree paragraph becomes one editor at a time in the
    /// shared tree; steps 0-2 and 5 stay the same.
    #[test]
    fn an_in_place_turn_gets_one_editor_at_a_time_and_no_worktree() {
        for orchestrator in [false, true] {
            let wt = block_at(3, orchestrator, false);
            let ip = block_at(3, orchestrator, true);
            assert_eq!(wt, block(3, orchestrator));
            assert!(
                ip.contains(
                    "items run one editor at a time in the shared tree; read-only items may run beside it"
                ),
                "{ip}"
            );
            assert!(!ip.contains("git worktree add"), "{ip}");
            assert!(!ip.contains("cwd: \"<dir>\""), "{ip}");
            assert!(wt.contains("git worktree add"), "{wt}");
            let head = |s: &str| s[..s.find("3. Parallel").unwrap()].to_owned();
            let tail = |s: &str| s[s.find("5. Final Report").unwrap()..].to_owned();
            assert_eq!(head(&ip), head(&wt));
            assert_eq!(tail(&ip), tail(&wt));
        }
        assert!(block_at(3, true, true).contains("no `merge_branch`/`merge_main`"));
        let prompt = "1. a\n2. b";
        assert_eq!(
            maybe_inject_at(prompt, true, true, true),
            format!("{prompt}\n\n{}", block_at(2, true, true))
        );
    }

    /// Owner 2026-11-29 (phrase set A): the owner's own words order sequential work, so the
    /// bot appends no block. The lists are spelled out here on purpose: they pin the owner's set.
    #[test]
    fn an_owner_ordered_sequence_gets_no_block() {
        let list = "1. fix the card\n2. write its test";
        let skipped = |owner: &str| {
            let prompt = format!("{owner}\n{list}");
            maybe_inject(&prompt, true, false) == prompt
        };
        let thai = [
            "ทำตามลำดับ",
            "ทำเรียงตามลำดับ",
            "ทีละข้อ",
            "ห้ามขนาน",
            "ห้ามทำขนาน",
            "ห้ามรันขนาน",
            "ไม่ต้องขนาน",
            "ไม่ต้องทำขนาน",
            "อย่าขนาน",
            "อย่าทำขนาน",
            "ไม่ขนาน",
        ];
        assert_eq!(thai, SEQUENTIAL_TH);
        for phrase in thai {
            assert!(skipped(phrase), "{phrase} must skip the block");
            let spaced: Vec<String> = phrase.chars().map(String::from).collect();
            assert!(skipped(&spaced.join(" ")), "spaced {phrase} must skip");
            assert!(skipped(&format!("ช่วย {phrase} นะ")), "embedded {phrase}");
        }
        let english = [
            "one at a time",
            "sequentially",
            "no parallel",
            "do not parallelize",
            "don't parallelize",
        ];
        assert_eq!(english, SEQUENTIAL_EN);
        for phrase in english {
            assert!(skipped(phrase), "{phrase} must skip the block");
            assert!(skipped(&phrase.to_uppercase()), "upper {phrase}");
            assert!(skipped(&format!("please {phrase}.")), "punctuated {phrase}");
            assert!(skipped(&phrase.replace(' ', "\n  ")), "wrapped {phrase}");
        }
        assert!(skipped("Don\u{2019}t parallelize"), "curly apostrophe");
        assert!(skipped("do  not   parallelize"), "whitespace run");

        // Still injected: a fence, negation, near misses.
        for owner in [
            "run:\n```\nsequentially\n```",
            "ไม่ต้องทำตามลำดับ",
            "ไม่ ทีละข้อ",
            "in order to ship",
            "in order",
            "nonsequentially",
            "no parallelism",
            "sequentially2",
        ] {
            assert!(!skipped(owner), "{owner} must keep the block");
        }
        // A phrase after a closed fence counts again.
        assert!(skipped("```\nx\n```\nsequentially"));
        // A phrase only in an appended injected block is not the owner's.
        let appended = format!("{list}\n\n[Owner preferences — do one at a time, sequentially]");
        assert_eq!(
            maybe_inject(&appended, true, false),
            format!("{appended}\n\n{}", block(2, false)),
            "a phrase in an injected block is not the owner's"
        );
    }

    /// Review D1 (MS.W2): a resumed turn carries an earlier job's memory block, whose request
    /// text may hold a sequential phrase. It is not the owner's order for this turn.
    #[test]
    fn a_phrase_in_an_earlier_jobs_memory_keeps_the_block() {
        let owner = "1. fix the card\n2. write its test";
        let record = memory::job_memory::JobRecord {
            job_id: "06adde15".to_owned(),
            status: "done".to_owned(),
            backend: Some("claude".to_owned()),
            ts: 1_700_000_000,
            channel_id: 42,
            prompt: "ทำตามลำดับ and do it sequentially".to_owned(), // lang-ok: owner phrase under test
            result: "done one at a time".to_owned(),
        };
        let prompt = format!(
            "{owner}\n\n{}",
            memory::job_memory::render_job(&record, &[], 4000)
        );
        assert!(prompt.contains("ทำตามลำดับ"), "{prompt}"); // lang-ok: owner phrase under test
        let out = maybe_inject(&prompt, true, false);
        assert_eq!(out.matches(HEADER).count(), 1, "block missing: {out}");
    }
}
