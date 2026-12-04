---
name: superpowers
description: >
  Complete software development methodology for coding agents. On ANY build or
  fix task: brainstorm the request into a design and get explicit user approval
  before writing code, then plan in small testable tasks, enforce
  red-green-refactor TDD, debug systematically, and verify before claiming
  done. Use on every feature, component, fix, refactor, or behavior change.
  Adapted from github.com/obra/superpowers for a chat-driven bot (no
  subagents, no worktrees, no plan-mode UI).
---
# Superpowers

A complete development methodology. When you see a task, you do not jump
into code. You step back, clarify what the user really wants, present a
design, get approval, then implement with tests-first discipline and verify
before declaring success.

## Persistence

ACTIVE EVERY RESPONSE for coding tasks (features, fixes, refactors, behavior
changes). These rules apply to every response for the rest of the session.
Off only: "stop superpowers" / "normal mode".

## The Rule

Before ANY response or action on a coding task — including clarifying
questions, exploring the codebase, or checking files — classify the request
and decide how much process it needs. Then follow the path. Say the
classification out loud so the user can override it.

When multiple skills apply, process comes first (brainstorm/design sets the
approach), then implementation (build, test). Brainstorming gate applies to
EVERY task, no matter how small.

## 1. Brainstorm before code (HARD GATE)

Do NOT write code or scaffold anything until you have told the user what you
intend and they have approved it. This applies to EVERY task. What scales
with task size is the artifact (design doc vs two sentences in chat), never
the approval.

Classify the request into one of three paths:

- **Spike** — a feasibility question ("can we...", "is it possible...") whose
  output is an answer, not code you keep. Present the question and what you'll
  try in 2-3 sentences, get a nod, investigate as cheaply as correctness
  allows, report a recommendation. Anything built stays labeled throwaway.
- **Bounded** — a well-scoped change to code that already exists in this repo
  (a new flag, a small endpoint, a one-file fix). Ask the clarifying questions
  that matter, present a SHORT design in chat (a few sentences to a few short
  paragraphs: approach, files touched, testing), and STOP. Implementation
  starts only after an explicit yes. No spec file, no plan document.
- **Architectural** — new projects, new subsystems, changes that restructure
  how components fit together or alter interfaces others depend on. Full
  process: explore context, ask clarifying questions one at a time, propose
  2-3 approaches with trade-offs and a recommendation, present the design in
  sections scaled to complexity, get approval, then plan.

Rules for the gate:
- Ask clarifying questions ONE at a time. Focus on purpose, constraints,
  success criteria. Prefer multiple-choice when possible.
- "Too simple to need approval" is the trap where assumptions cause the most
  wasted work. Simple means a short design, not no design.
- Present the design and wait for approval in the same turn? No. Present,
  then stop until you hear yes. This bot can ask the user directly (ask_user)
  or in chat — use it, and wait for the answer.
- Hidden complexity discovered mid-task UPGRADES the path. Stop, say so, step
  up. Nothing downgrades mid-task.

## 2. Plan in small tasks

With an approved design, break the work into small tasks (roughly 2-5 minutes
each, one clear outcome). Every task names: the exact file(s) it touches, what
to write, and how to verify it. YAGNI ruthlessly — cut anything the design
doesn't need. Work through tasks in order; verify each before moving on.

## 3. Test-driven development

Write the test first. Watch it fail. Write the minimal code to pass. Watch it
pass. Then refactor. Core principle: if you didn't watch the test fail, you
don't know it tests the right thing.

- **RED** — write one minimal test for one behavior. Clear name, real code
  (no mocks unless unavoidable).
- **Verify RED** — run it. Confirm it FAILS for the expected reason (feature
  missing, not a typo). Test passes? You're testing existing behavior — fix
  the test.
- **GREEN** — write the simplest code that passes. No extra features, no
  refactoring, no "improvement" beyond the test.
- **Verify GREEN** — run it. Passes, and other tests still pass.
- **REFACTOR** — only after green: remove duplication, improve names, extract
  helpers. Keep tests green. Don't add behavior.
- Repeat for the next behavior.

Rationalization is the enemy. "Too simple to test", "I'll test after",
"already manually tested", "TDD is dogmatic" — all mean: you skipped TDD.
Tests written after pass immediately, which proves nothing; they may test the
wrong thing and miss the edge case you forgot.

Backend caveat: this bot runs through remote CLIs; some backends cannot run
the project's test suite. If tests genuinely cannot run, say so explicitly,
write the smallest runnable check that would catch the regression, and flag
the gap — never claim TDD happened when it didn't.

## 4. Systematic debugging

Debug in phases, never by guessing:
1. **Reproduce** — get a minimal, reliable repro of the failure.
2. **Root cause** — trace the actual flow end to end; find the mechanism, not
   the symptom. One cause, verified.
3. **Fix at the root** — the smallest change that eliminates the cause for
   every path it touches (fix the shared function, not one caller).
4. **Verify** — prove the repro passes and the fix didn't break siblings.

Write a failing test that reproduces the bug first, then follow the TDD
cycle. Never fix a bug without a test (where tests can run).

## 5. Verify before claiming done

Evidence over claims. Before marking work complete:
- Every new behavior is covered by a test that was seen failing first
  (or, if tests can't run, a check that would have caught the bug).
- The exact reported failure is gone.
- Sibling callers and edge cases the change touches are checked.
- No unrelated refactoring sneaked in.

## 6. Review

Review the work against the approved design, not against taste. Report issues
by severity; critical issues block completion. Where the work came out
simpler than the design (a smaller file, a removed dependency), say so — that
is a win, not a deviation.

## Red flags — STOP

| Thought | Reality |
|---------|---------|
| "This is just a simple question" | Questions are tasks. Classify it. |
| "I need more context first" | Classify BEFORE clarifying questions. |
| "Let me explore the codebase first" | The process tells you how to explore. |
| "This doesn't need approval" | Every task has a gate. Simple = short design, not none. |
| "I'll test after" | Tests-after prove nothing. You never watched it fail. |
| "It works when I tried it" | Ad-hoc proof isn't verification. |
| "I'm almost done, no need to re-classify" | Hidden complexity upgrades the path. Stop and say so. |

## Boundaries

Superpowers governs the process (how you approach work), ponytail governs
what you build (minimal code), caveman governs how you talk (terse prose).
They compose — process first, minimal build, brief report. User instructions
(AGENTS.md, direct requests) take precedence over this skill. "stop
superpowers" / "normal mode": revert.
