---
name: converge
description: Audit the code against the repo goal's acceptance items or a spec (FR/SC/user stories) and report every gap as missing / partial / contradicts / unrequested with severity and file evidence, capped at 30 findings; lists goal items that are ticked but unproven. Read-only. Derived from github/spec-kit converge (MIT). Use after building a feature, before calling it done.
---

# Converge

Input: $ARGS (a spec path or text; empty = the repo goal block in this prompt). Read-only: change no
code, spec or goal.

1. **Intent inventory**: one key per acceptance item (`a1`..), FR-nnn, SC-nnn (buildable ones only)
   and acceptance scenario (`US1/AC2`), plus the AGENTS.md rules they touch.
2. **Scope**: files the spec/plan names plus a search for each item's concepts; stay inside it.
3. **Assess every item, ticked or not**: a ticked box or a commit message is not evidence. Evidence is
   code you read (`path:line`), a test that asserts the behaviour, or output you ran now.
4. **Classify** each gap:
   - `missing`: absent. `partial`: exists, does not fully satisfy.
   - `contradicts`: conflicts with the intent or an AGENTS.md rule.
   - `unrequested`: code no item asks for (flag only; never delete).
5. **Severity**: CRITICAL = breaks an AGENTS.md rule, or missing/contradicts on a P1 story. HIGH =
   missing/partial on a core FR or acceptance item. MEDIUM = partial on a secondary item, or
   unrequested with unclear reason. LOW = polish.

## Output
```
## Convergence findings (n of N, CRITICAL/HIGH first)
| ID | Gap | Severity | Source | Evidence (path:line / test / output) | Remaining work |
```
- Max 30 rows; past that, add `+k more (LOW/MEDIUM)` counts.
- **Unproven goal items**: ticked items with no evidence, one line each (`a3: <why unproven>`) — the
  owner unticks them on the goal card. Never emit a `SAENGHARNESS_GOAL` marker to untick.
- Counts: items checked, findings by gap and by severity.
- Nothing open: `Converged: every item has evidence` plus the counts.
