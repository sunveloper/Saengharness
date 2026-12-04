---
name: spec
description: Turn a feature request into a testable spec (prioritized user stories, Given/When/Then, FR-nnn, SC-nnn), resolve the few real ambiguities with at most 5 multiple-choice questions, then a short plan with a Constitution Check against AGENTS.md, and a ready goal (objective + acceptance items) for the owner to set. Derived from github/spec-kit specify + clarify + plan (MIT). Use when the user asks to spec, scope or plan a feature before building it.
---

# Spec

Input: $ARGS (the feature request). Read the repo's README and AGENTS.md first; ground every line in them.

## 1. Draft (guess first)
Write the spec in one pass with informed guesses; record each guess under **Assumptions**.
- **User stories**, P1 first, each independently testable (P1 alone = a viable slice):
  `### US1 - <title> (P1)`, one-line journey, `Independent test:`, then
  `1. **Given** <state>, **When** <action>, **Then** <outcome>`.
- **Edge cases**: boundaries and error paths, one line each.
- **Functional requirements**: `FR-001: System MUST <capability>` — testable, no implementation detail.
- **Success criteria**: `SC-001: <measurable, tech-agnostic outcome>` (numbers, time, counts).
- At most 3 `[NEEDS CLARIFICATION: <question>]` markers, only where no reasonable default exists
  and the answer changes scope, security or UX. Everything else is a guess plus an assumption.

## 2. Clarify (max 5 questions)
Rank open points by impact x uncertainty. Ask at most 5, one per call, through `ask_user`
(2-5 mutually exclusive options, your recommended option first with a one-line reason). No tool:
ask them as a numbered list in one message and stop. Fold each answer into the spec (replace the
marker, add a `Clarifications` line); never ask what you can decide or what only affects
implementation.

## 3. Plan
- Approach in 5-10 bullets: files/modules touched, data, tests first, docs, smoke.
- **Constitution Check**: list each AGENTS.md rule the plan touches (branch/worktree, smoke with every
  test, config keys, bot text language, prompts English, UI one resolver, ...) and how the plan
  complies. Any deviation goes in a table, else write "No deviations":

  | Violation | Why needed | Simpler alternative rejected because |
  |---|---|---|

## 4. Goal for the owner
The owner sets goals; never emit a `SAENGHARNESS_GOAL` marker. End with a block to copy:
- `!goal set <one-sentence objective>`
- `Acceptance items (P1 first, max 12, each <= 300 chars):` then numbered lines
  `FR-001: ...` / `SC-001: ...`, each phrased as a check someone can verify. Over 12: merge or
  drop the lowest priority and say which.
