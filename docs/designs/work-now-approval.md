# `!work now`: one approval card per parent card

Status: built 2026-11-29 (W1 merge d8f85c5, W2 merge 7a74f95; drift review pass). As-built
deviations and open nits: TODO.md WN.W2.1. Approved with revision D7 (details only as a `.txt` file). Feature doc: [daily-work](../daily-work.md)
(updated in the same change as the code). Request: owner message 2026-11-29.

## Request
The owner's words: `!work now` posts a card to Discord that the owner approves or edits first. It
uses the title and description of the parent card, with the details of each child appended. Work
is split by parent: 1 parent card = 1 approval card = 1 thread.

## Decisions
- D1 (owner, gate 2026-11-29): every state write (`in_progress_state`, `code_review_state`) and
  the commit link go to **every child of mine under the parent that is not `done_state`**. The
  parent is never written. An `Impediment` on any of those children runs a fix round **in the same
  thread**.
- D2 (default, can be revised at the gate; the owner skipped this question): ✏️ opens a modal with
  2 inputs. (1) title, short, prefilled with the parent title, max 200 characters. (2) owner
  instructions, paragraph, optional, max 4000 characters. The card's AzDO text goes into the prompt
  unchanged. The instructions are added as a trusted `<owner_instructions>` block that overrides
  the card text where they conflict. The edited title is used in the commit subject and the prompt
  header. The branch ticket still comes from the parent's AzDO title and tags.
- D3 (default): approving a card **is** the readiness check. A group run skips the detail triage
  (`assess_details`, step 5b) and never parks as `waiting_details`.
- D4 (default): the automatic poll loop is unchanged (one target per card, `AZDO_AUTO_STATES` +
  `AZDO_AUTO_CREATOR`, settle, rank). It now skips a card that sits in an open approval card or in a
  group row (`group_id` set), so the 2 paths never run the same card.
  Superseded (2026-12-10) by [work-auto-batch](work-auto-batch.md): the automatic loop runs per
  parent (W17) and batches one poll's parents into one thread and merge (W18, `batch_parents`); the
  skip is now "row of an approved group" (`approved_for`).
- D5 (default): `!work now` no longer starts anything and no longer has a cap. Cards are cheap; runs
  happen one per approve, serialized by `poll_lock`. `AZDO_MAX_CARDS_PER_POLL`, `order_forced`
  and the forced-restart sweep apply to the automatic loop only, or are deleted where only `!work
  now` used them.
- D7 (owner, design gate 2026-11-29): every AzDO detail of the parent and its children (fields,
  description, repro steps, acceptance criteria, system info, comments) reaches Discord **only as
  an attached `.txt` file**, never as message text. The chat shows ids, titles, states, the
  owner's own edit, and status lines only. Applies to the approval card, the group thread head
  and the automatic loop's round-0 thread head (today `details_text` is inline there). One
  renderer: `prompt::details_file(parent, parent_comments, children)` builds the file text with
  no cut; `details_text` and `DETAIL_CHARS` are deleted when nothing else uses them (both gone
  2026-11-29).
- D6 (default): a new `!work now` while an older card for the same parent is still open
  **supersedes** it. The old card is edited to `⏭️ แทนด้วยการ์ดใหม่` with its buttons removed, and a
  fresh card with re-read data is posted. Approve keeps the old "start over" semantics: the
  children's rows are restarted (`Store::restart`), so every approve opens a new thread.

## Goals
- G1 `!work now` (any time, ignores work hours and the creator, like today):
  - It reads `fetch_work_plan` and builds approval groups.
  - (a) A parent P with ≥1 card of mine under it that is not Done: children = those cards.
  - (b) A card of mine that has children of its own is a parent itself. Its children are its
    not-Done children, whoever they are assigned to, as `group_children` + `work_target` see them
    today. It is not listed again under its own parent.
  - (c) A card of mine with no parent and no children: a solo group. The card is both the header
    and the only child, so writes go to it.
  - A group whose children are all Done posts nothing.
  - It posts one card per group in the main channel. The reply in the command channel is
    `` `!work now`: ส่งการ์ดขออนุมัติ N ใบ (ต่อ parent) — กด ✅ เพื่อเริ่ม `` (or `… ไม่มีงานที่ยังไม่
    Done`), with INFO `work: approval cards posted` (cards, superseded, children, total).
- G2 The card is an embed plus one action row plus one attached file (D7):
  - Embed title: `📋 WI #P <title>`, linking to the parent URL.
  - Description: parent type and state, then one line per child `• WI #c <title> · <state>`
    (ids, titles and states only; no description text, no comment text).
  - Footer: `อนุมัติแล้วเปิด 1 thread · เขียน state/link ลง child N ใบ · parent ไม่ถูกแตะ ·
    รายละเอียดทั้งหมดอยู่ในไฟล์แนบ`.
  - File `WI-<P>-details.txt` (UTF-8): `details_file` of the parent, its comments, every child and
    their comments, full text, no cut. The comments of the parent and each child are read for it
    (`comments_of`, failure = WARN and the file says `(comments unreadable)`).
  - Buttons: `✅ อนุมัติ` (Success), `✏️ แก้ไข` (Secondary), `❌ ไม่ทำ` (Danger).
  - Once the card is edited, the message content (not an embed field; as built,
    `approval::content`) shows the edited title and the first 300 characters of the instructions
    (the owner's own text, not AzDO details).
  - Every repaint keeps the attached file: the edit never sends an `attachments` list that drops
    it (a test asserts the repaint edit carries no attachment change).
- G3 ✏️ opens the D2 modal. Submit stores the title and instructions on the approval row,
  repaints the card (the buttons stay) and leaves it open. Editing again prefills both inputs with
  the stored values.
- G4 ✅:
  - Approval row `open` -> `approved` (one compare-and-set; a second press reads `already`).
  - The card is repainted `▶️ อนุมัติแล้ว — กำลังเริ่ม`, with no buttons.
  - `Work::run_group` is spawned. It waits for `poll_lock` (`lock().await`, not `try_lock`) and
    re-reads P and the children (`fetch_by_ids`), dropping children that are now Done. If none are
    left, the card is repainted `ไม่มีงานเหลือ` and nothing is written.
  - Then, in this order:
    1. Workspace sync (step 0 as today).
    2. Restart each child's row with `group_id = P`.
    3. Open one thread `[WI-P][<backend>][<session>]` and run turn 0.
    4. Head message: `### 📋 WI #P <title>`, the child id/title/state lines and the owner's
       edit, with `WI-<P>-details.txt` attached (re-read data, D7). No detail text inline.
    5. `PATCH` in-progress on every child.
    6. Clean-tree check, then the branch. Name from P (type = `branch_type_for(P type)`,
       ticket = `ticket_for(P)`, title slug = the edited or P title).
    7. One implementation turn (`group_prompt`).
    8. Commit. Subject = `commit_subject` with the edited or P title. Body = `AB#c` for each
       child (one line; since 2026-12-09 `#<P> #<c1> ...`, see [work-parent-link](work-parent-link.md)), each child URL, then `branch … · backend …`. Hook fix rounds as today.
    9. Push and merge as today.
    10. Commit link on every child, then the code-review state on every child.
    11. Every child row becomes `codes_review` with the same thread, branch and sha, and its own
        `rev` and `last_comment_id`.
  - Gate lines and auto-answer work as today (`AZDO_AUTO_ANSWER`). Parking for an answer puts
    every child row in `waiting_answer` with the same note.
- G5 ❌: approval row -> `rejected`, card repainted `🚫 ไม่ทำ` with no buttons, nothing written
  anywhere. A later `!work now` posts the card again.
- G6 Review watch, done per group (`group_id` set):
  - `watch_reviews` reads every `codes_review` row as today, then groups the results by
    `group_id`.
  - A child at `done_state` -> that row is `done`, with no thread notice. When the last child of a
    group is done, one notice is posted: `✅ WI #P: child ทุกใบ Done แล้ว — จบงานนี้`.
    (WN.W2.1) A `failed`/`stale` row does not block it: finished = no row still active and at
    least one `done`; the notice then names the failed children.
  - Children at an Impediment state with new content (the rule as today, per child) -> ONE
    fix round for the group in the stored thread. Its targets are those Impediment children:
    in-progress, then commit and merge, link, code-review on those children only. Their
    attempts go up by 1, the cap is `max_attempts` per child, and the round carries
    `<review_feedback>` plus their fresh comments.
  - Children still in Code Review are not written.
  - `watch_waits` resumes a `waiting_answer` group once: it reads the thread reply once and resumes
    the same targets; a child already Done is closed `done` (no AzDO write) and left out (WN.W2.1).
  - `recover()` posts one notice per thread, not per row.
  - `!clear` in the thread forgets every row of the group, as `forget_thread` already does by
    `thread_id`.
- G7 Rows without `group_id` (the automatic loop) keep today's per-card paths unchanged.
- G8 One resolver for the pick rule: `pick_rule_text` describes the new `!work now` (cards per
  parent, owner approves, writes go to the children). `!work help` and the status card print it.
  The status card adds the line `🗳️ รออนุมัติ N การ์ด`, read from the approvals table.

## Non-Goals
- No change to the automatic loop's pick, settle, rank or single-card run.
- No write to the parent card, ever (state, link, comment).
- No edit of AzDO text from Discord (the modal edits only the bot's prompt and commit subject).
- No expiry timer on open cards; superseding (D6) is the only replacement.

## Design

### Data
- Migration appended to `bot::MIGRATIONS` (after `AUTO_SCHEMA`, as its own constant
  `APPROVAL_SCHEMA` in `work.rs`):
  ```sql
  CREATE TABLE azdo_work_approvals (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      parent_id INTEGER NOT NULL,
      child_ids TEXT NOT NULL,          -- JSON array of the children shown on the card
      channel_id INTEGER,
      message_id INTEGER,
      status TEXT NOT NULL,             -- open | approved | rejected | superseded | empty
      title TEXT,                       -- owner's edited title, NULL = parent title
      instructions TEXT,                -- owner's instructions, NULL = none
      created_at REAL NOT NULL,
      updated_at REAL NOT NULL
  );
  CREATE INDEX azdo_work_approvals_parent ON azdo_work_approvals (parent_id, status);
  ALTER TABLE azdo_work_items ADD COLUMN group_id INTEGER;
  ```
- `Row.group_id: Option<i64>`, `Patch.group_id`. `Store` gains: `approval_open(parent)`,
  `insert_approval`, `approval(id)`, `set_approval_message`, `approval_cas(id, from, to)` (returns
  whether this call won), `set_approval_edit(id, title, instructions)`, `open_approval_children()`
  (every child id of an `open` row, for the automatic loop's skip), and `group_rows(group_id)`.

### Custom ids (kind `work::KIND = "work"`, already defined)
- `saengharness:work:approve:<approval_id>`, `…:edit:<approval_id>`, `…:reject:<approval_id>`, modal
  `saengharness:work:submit:<approval_id>`. The approval id, not the parent id, tells a superseded card
  apart: a click on any row that is not `open` repaints that card from its stored status and acks
  with `already` (`ตอบการ์ดนี้ไปแล้ว`).

### Code
- `crates/bot/src/work/approval.rs` (new): `ApprovalGroup { parent: WorkItem, children:
  Vec<WorkItem> }`, `approval_groups(groups, cfg) -> Vec<ApprovalGroup>` (pure; rules G1 a–c),
  `card(group, approval) -> Message` and `repaint(status, approval) -> Edit` (pure; limits below),
  `modal(approval, parent_title) -> Modal`, `parse_custom_id(&str) -> Option<(Verb, i64)>`.
- `work.rs`:
  - `handle_command("now")` calls `post_approvals()`, which replaces `poll_now()`.
    `poll_inner`'s `restart` path is deleted.
  - `Work::click(click)` (approve / edit / reject / submit).
  - `run_group(approval_id, targets, round, owner_answer)` reuses `run_card`'s steps. The coder
    turns them into shared helpers (`run_card` for one card = `run_group` with one target and no
    group). It must never be a copy-pasted second loop.
  - `watch_reviews` and `watch_waits` group by `group_id`. `recover` dedupes by thread.
    `auto_groups` skips the children of open approvals and the rows with a `group_id`.
- `work/prompt.rs`: `group_prompt(cfg, parent, targets_with_comments, parent_comments, branch,
  edit, owner_answer, round)`:
  - `<work_item>` = the parent (the feature).
  - `<child_work_items>` = one `<child id=..>` block per target plus its comments.
  - Optional `<owner_instructions>` (trusted, outside the UNTRUSTED note).
  - The rule text: implement every child in one change. Every write goes to the children; the bot
    does it.
  - `details_file(parent, parent_comments, children: &[(WorkItem, Vec<Comment>)]) -> String`
    (D7): one section per card (type, state, assigned, priority, iteration, tags, description,
    repro steps, acceptance criteria, system info, comments), parent first, no cut. The
    approval card, the group head and the automatic loop's round-0 head (`run_card`, parent +
    that card) all attach it; `details_text` goes once its last caller is gone.
- `out.rs`: `Input` gains `paragraph: bool` (default false in `Input::required` and every
  literal); line ~1017 picks `TextInputStyle::Paragraph` when set.
- `router.rs`: an arm `Some(crate::work::KIND)` -> `Router::work` (`router/clicks.rs`), which takes
  `self.commands.as_ref().and_then(|c| c.work.clone())`. Not wired: ack + WARN
  `router: work click skipped`. The modal open must answer the interaction itself (no defer first).

### Limits (Discord embed: description 4096, total 6000)
- The card text holds only ids, titles (cut at 120 characters) and states: at most 30 child lines,
  past that one line `และอีก N ใบ` with the ids. The full text lives in the `.txt` file and the
  prompt, never cut.

### Logs (target `bot::work`)
- INFO:
  - `work: approval cards posted` (cards, superseded, children, total)
  - `work: approval card` (approval, parent, children)
  - `work: approval clicked` (approval, verb, outcome = `won`|`already`|`missing`)
  - `work: approval edited` (approval, title_changed, instructions_chars)
  - `work: group start` (approval, parent, targets, round)
  - `work: group in code review` (parent, children, sha)
  - `work: group fix round` (parent, targets, attempts)
  - `work: group done` (parent)
  - `work: card skipped` (reason `pending owner approval` | `owner group`)
- WARN: `router: work click skipped`, `work: approval card not posted` (send failed; the row stays
  `open` with no message id, and the next `!work now` supersedes it).
- ERROR: `work: approval row write failed`, `work: group state write failed` (child, state,
  error, next).
- The existing per-card lines keep their names.

### Failure rules
- In-progress write fails on any child: ERROR, every target row is `failed` with a note naming that
  child, and no code turn runs. Children written before it keep the in-progress state (logged).
- Code-review write fails on one child: that row is `failed` with a note, and the others become
  `codes_review`. A link write failure only WARNs, as today (superseded 2026-12-11: the bot writes no link, see work-parent-link addendum).
- Commit, push or merge fails: every target row is `failed`, as today for one card.

## Implementation plan
1. **W1 — approval card** (`work/approval.rs` new, `work.rs`, `out.rs`, `router.rs`,
   `router/clicks.rs`, `lib.rs` MIGRATIONS hook if needed, tests). Includes:
   - the schema and Store methods;
   - `approval_groups`, the card and repaint, the modal with a paragraph `Input`;
   - `!work now` -> `post_approvals` (D5, D6), `Work::click` for edit, submit and reject;
   - approve doing the compare-and-set and calling `run_group`, which in W1 runs the existing
     `run_card` on the oldest target (the behaviour moves to the group in W2);
   - the automatic-loop skip (D4), the `pick_rule_text` and status line (G8), and the router arm;
   - D7: `prompt::details_file`, attached to the approval card and to `run_card`'s round-0 head
     (which then posts no detail text inline); `details_text` deleted if unused.

   Tests in `crates/bot/tests/daily_work.rs` (plus `out` and `router` tests):
   - T1 `!work now` posts one card per parent, with no PATCH, thread or turn;
   - T2 the card text has ids, titles and states, custom ids, and a `WI-<P>-details.txt` file
     holding the parent and child descriptions and comments; no description or comment text
     appears in any posted message content or embed (D7); a 40-child group fits the limits;
   - T3 rules G1 a/b/c and an all-Done group;
   - T4 ✏️ opens the modal with the title prefilled and the second input `Paragraph`; submit
     stores and repaints (the edit keeps the file), and a second ✏️ prefills the stored values;
   - T5 ❌ writes nothing and repaints;
   - T6 a second `!work now` supersedes, and a click on the old card is `already`;
   - T7 a double ✅ runs once;
   - T8 the automatic loop skips a child of an open card;
   - T9 help and status print the one pick rule;
   - T10 an `Input` with `paragraph` renders `TextInputStyle::Paragraph`;
   - T20a (D7) the automatic loop's round-0 head attaches the `.txt` file and posts none of the
     card text inline (rewrite the existing thread-details tests).

   Forced-poll tests that assert the old restart and sweep are rewritten or deleted, each named
   in the report. Smoke files using `poll_now` must still compile.

   Docs: `docs/daily-work.md` Commands (`!work now`), Log lines, State.
2. **W2 — group run** (`work.rs`, `work/prompt.rs`, tests). Includes `run_group` per G4 with
   shared helpers out of `run_card`, `group_prompt`, commit body `AB#` per child, group-aware
   `watch_reviews` / `watch_waits` / `recover` (G6), and the failure rules.

   Tests:
   - T11 ✅ on a parent with 2 open children and 1 Done: one thread, one impl turn, one commit
     whose body has `AB#c1` and `AB#c2`; PATCH in-progress, link and code-review on c1 and c2
     only; zero PATCH on the parent and the Done child; both rows `codes_review` with the same
     thread and sha;
   - T12 the edited title is in the subject, and `<owner_instructions>` is in `prompt.md`;
   - T13 Impediment on c2 only: one fix round in the same thread, writes on c2 only;
   - T14 Impediment on c1 and c2 in one poll: one round, not two;
   - T15 both children Done: one notice, both rows `done`;
   - T16 a solo group (G1 c) writes to the card itself;
   - T17 a code-review write failure on one child fails only that row;
   - T18 a gate park and a reply resume the group once;
   - T19 `recover` posts one notice per thread;
   - T20b (D7) the group head attaches the `.txt` file with the parent and child texts and posts
     none of that text inline.

   Docs: `docs/daily-work.md` Flow (new group steps), Prompts, Statuses; `config.example.toml`
   untouched (no new key); README row unchanged.

## Verification
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p bot --test all -- daily_work::` (all daily_work,
  the touched file).
- `… test -p bot --test all -- out:: router::` for the `Input` and router arm tests (the touched
  files), or the exact test names if the filters are wider.
- `cargo clippy -p bot --tests` with no new warning in the touched files; the commit gate
  (`cargo xtask gate`) exit 0 before each commit.
- Manual, owner (optional): `!work now` on the real org; read 1 card, ✏️, ✅, then watch the
  taskboard Tasks move to In Progress / Code Review while the parent PBI stays put.
