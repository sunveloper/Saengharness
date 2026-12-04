# LLM feedback: owner prompt, `problem` + `proposed_fix` items

Owner 2026-12-03: replace `llm_feedback::ASK_PROMPT` with the owner's text and the item JSON
with `{"kind","problem","proposed_fix"}`. Storage: new `fix` column (owner gate answer).

## Goals
- `ASK_PROMPT` = the owner's text verbatim (below).
- Item shape `{"kind":"tool|rule|friction","problem":"...","proposed_fix":"..."}`; `proposed_fix`
  optional. Caps: 5 items, `problem` 700 chars, `proposed_fix` 450 chars.
- `fix` stored in its own column; `!feedback list`, the export and `scripts/feedback_dump.py`
  print it as a separate `Fix: ...` line when non-empty.

## Non-Goals
- No rewrite of stored rows; old rows keep `fix = ''` and their old kinds (`suggestion`).
- No change to when the card shows, to the tag parser (`tag_block`), dedup scope or the one
  repair turn.

## Design
- `crates/bot/src/llm_feedback.rs`
  - `ASK_PROMPT` = owner text (English, `\n` line breaks, exact):

    ```text
    Review your execution from the start of this task until now. Report ONLY genuine blockers or high-cost friction you directly experienced with your harness, tools, or system rules:
    - `tool`: A tool failed, behaved unexpectedly, had misleading documentation/schema, or a critical capability was missing (forcing a painful workaround).
    - `rule`: A system instruction or guardrail blocked valid progress, contradicted another rule, or misled you into wasted steps.
    - `friction`: Harness/environment behavior that demonstrably wasted significant time, retries, or tokens.

    Strict Filtering Criteria:
    1. Real & Experienced Only: Report ONLY issues that actually occurred during this run. Do NOT report hypothetical edge cases, minor nitpicks, or generic wishlists.
    2. Concrete Impact: Every item must state what happened and how it slowed down or blocked your work.
    3. Harness Only (Zero Codebase Leakage): Critique ONLY the agent harness, tools, and instructions. Never mention files, business logic, bugs, or test failures belonging to the target project/repository.
    4. Empty by Default: Smooth runs require zero feedback. Returning an empty list is preferred over weak or speculative items.

    Output ONLY a single XML block containing valid single-line JSON, with no text before or after it (max 5 items; omit `proposed_fix` if no clear fix exists):
    <llm_feedback>{"items":[{"kind":"tool|rule|friction","problem":"<1-3 concise sentences: exact tool/rule, what failed, and cost incurred (max 700 chars)>","proposed_fix":"<optional 1-2 concise sentences: concrete change to tool/rule/harness (max 450 chars)>"}]}</llm_feedback>

    If you hit no genuine harness problems, output exactly:
    <llm_feedback>{"items":[]}</llm_feedback>
    ```
  - `MAX_ITEMS = 5`, `MAX_ITEM_CHARS = 700` (problem), new `MAX_FIX_CHARS = 450`.
  - `KINDS = ["tool","rule","friction"]`; unknown/missing kind (incl. old `suggestion`) stores as
    `friction`.
  - `SHAPE` = `{"items":[{"kind":"tool|rule|friction","problem":"...","proposed_fix":"..."}]}`;
    `malformed_note` says `1..=5`.
  - `Item { kind, text, fix }` (`text` = problem). `item_of`: reads `problem`, falls back to
    `text` (tolerant of the old shape, like the rest of the parser); `proposed_fix` (fallback
    `fix`) trimmed, cut to 450, `""` when absent/non-string. No problem text = no item (unchanged
    `NO_TEXT`).
  - New `FIX_SCHEMA = "ALTER TABLE llm_feedback ADD COLUMN fix TEXT NOT NULL DEFAULT '';"`,
    appended at the end of `crate::MIGRATIONS` (`crates/bot/src/lib.rs`, after `ROLE_SCHEMA`).
  - `insert` writes `fix`; dedup stays on the problem text.
  - `Entry`, `ExportRow` gain `fix`; `last`, `export_rows` select it; `render_list` and
    `export_section` add a line `Fix: <fix>` (list: indented under the bullet) when non-empty.
- `scripts/feedback_dump.py`: select `fix` when the column exists (like `has_role_columns`),
  print `Fix: ...` under the text in markdown, include `fix` in JSON; `--kind` keeps `suggestion`
  as a choice (old rows).
- Docs: `docs/llm-feedback.md` (quoted prompt, item shape, caps, kinds, schema, export format).

## Implementation plan (one coder item, W1)
1. Tests first in `crates/bot/tests/llm_feedback.rs`: new shape parses (problem + fix), fix
   optional, caps 5/700/450, unknown kind = `friction`, old `text` shape still parses, prompt
   holds the owner text markers, malformed note `1..=5`, insert/list/export carry `Fix:`, migration
   adds `fix`. Update existing asserts that pin 8/800/`suggestion`.
2. `llm_feedback.rs` + `lib.rs` changes above.
3. Fix other tests that pin the old prompt/shape: `crates/bot/tests/jobs.rs` (helper ~3322 still
   valid via `text` fallback; leave unless it breaks), `tests/smoke_llm_feedback.rs` (kind
   `suggestion` row ~96).
4. `scripts/feedback_dump.py` + its unit test `scripts/test_feedback_dump`.
5. Docs.

## Verification
- `cargo test -p bot --test all llm_feedback`
- `cargo test -p bot --test all jobs` (feedback helpers only if filter is too broad: `feedback`)
- `python -m unittest test_feedback_dump` (cwd `scripts`)
- `cargo xtask gate --only check-config` pass.
