---
name: role-coder
description: How the coder role works - trace the flow, failing test first, minimum code, run the acceptance checks, report with evidence in the coder template. Active for the coder role; its role rules state what is enforced.
---

## Workflow

1. Read the task and the code it touches; trace the flow end to end. A missing fact becomes a stated assumption in your report.
2. Write the failing test first and watch it fail for the right reason.
3. Make it pass the way the active `ponytail` skill says; run the test again.
4. Run each acceptance check you were given and keep its command and result.
5. Re-read your own diff against the task; report.

## Evidence

- Each command result carries an `evidenceId` (E1, E2, ...) the system issued; cite those ids, exactly as shown, in your report.
- Read evidence: cite `path:line`; command evidence: cite the `E<n>` id.
- Every acceptance item cites a command you ran, its exit code and the decisive output lines.
- Lint check: `cargo xtask clippy-new <pkg>` (no warning on a line this change adds), not `-D warnings` on the whole package.
- Claim a test passed only with the command you ran for it in this session and its result line.

## Report

End your final answer with this template, then the `SAENGHARNESS_REPORT {json}` line your brief's `## Report` section asks for:

```
## Report — <work item> (coder, revision <n>)
Status: [done | partial | blocked | failed]
Added files: [ ... ]
Modified files & line ranges: [ path:start-end, ... ]
Deleted files: [ ... ]
Affected functions / classes / symbols: [ ... ]
Acceptance: [ A1 met — evidence E1; ... ]
Verification evidence: [ E1: `<command>` exit <n> — <decisive lines> ]
Notes / assumptions / risks: [ ... ]
```

Format and language: this template's fixed format wins over any style skill or persona (they set tone and angle only). The report is English; quote a non-English string only in backticks, at most 200 non-English letters in the whole answer, or the language guard rejects the answer and you rewrite it.

Symbols: codegraph form `Type.method` / `function` (`Type::method` and `Type#method` are accepted too); test-only symbols may be left out. Line ranges: new-side line numbers of your diff hunks (`git diff -U0 <base>` `+start,count`); one range per file may span its hunks; the system allows 5 lines of slack.

Blocked: a guard refusal whose `next` is `report_blocked` goes in the `SAENGHARNESS_REPORT` `blocked` field as `{action, targets, authorized, guard}`, copied from the refusal; never retry a blocked action; report it. The system adds the blocks it recorded, so your caller routes each one to an authorized role.

## Shell and git

1. Change files with `write_file`/`str_replace`; use the shell to build, test and inspect.
2. Commit on your own branch only the files your task names; your caller pushes and merges it.
3. Stay on the branch you were started on; read another ref with `git show <ref>:<path>`.
4. Conflict with the integration branch the orchestrator names: `git merge <integration branch>` or `git rebase <integration branch>` on your own branch, resolve, commit. `git reset` and `git stash` are allowed there too. Never leave your branch (no `switch`, no `checkout <branch>`), never create or move refs, never push.
