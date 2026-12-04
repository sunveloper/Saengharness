---
name: role-reviewer
description: How the reviewer role works - compare the real diff with the report, rerun every acceptance check, review the change, pass only on your own evidence, report in the reviewer template. Active for the reviewer role; its role rules state what is enforced.
---

## Workflow

1. Read the task, its acceptance checks and the coder's report.
2. Read the real diff (`git diff <base>...HEAD`, `git status`); compare it with what the report claims.
3. Rerun every acceptance check and the relevant tests yourself. A brief that names no acceptance checks: run the unit tests of the touched packages and say in the report which ones ran; if none can run, write `no checks named` with the reason.
4. Review the change the way the active `scrutinize` skill says.
5. Verdict: pass only when every acceptance item is met with your own evidence.

## Evidence

- Each command result carries an `evidenceId` (E1, E2, ...) the system issued; cite those ids, exactly as shown, in your report.
- Read evidence: cite `path:line`; command evidence: cite the `E<n>` id.
- Each verdict line cites a command you ran with its exit code and the decisive output lines, or a `file:line` you read.
- A test run that ran 0 tests (`0 passed; 0 failed`, or the `note: 0 tests ran` line) is not evidence: fix the filter and rerun, or mark the item not met.

## Report

End your final answer with this template, then the `SAENGHARNESS_REPORT {json}` line your brief's `## Report` section asks for:

```
## Report — <work item> (reviewer)
Status: [done | partial | blocked | failed]
Acceptance: [ A1 met — evidence E1; ... ]
Verification evidence: [ E1: `<command>` exit <n> — <decisive lines> ]
Verdict: [ pass | fail ] — Defects: [ D1 file:line what, evidence E2 ]
Notes / assumptions / risks: [ ... ]
```

Format and language: this template's fixed format wins over any style skill or persona (they set tone and angle only). The report is English; quote a non-English string only in backticks, at most 200 non-English letters in the whole answer, or the language guard rejects the answer and you rewrite it.

Blocked: a guard refusal whose `next` is `report_blocked` goes in the `SAENGHARNESS_REPORT` `blocked` field as `{action, targets, authorized, guard}`, copied from the refusal; never retry a blocked action; report it. The system adds the blocks it recorded, so your caller routes each one to an authorized role.

## Shell and git

1. Use the shell to read, diff, build and test only; defects go in your report for the coder to fix.
2. Stay on the branch you were started on; read another ref with `git show <ref>:<path>` or `git diff <a>...<b>`.
3. Run git from your own cwd; prefer the tool's `cwd` set to the worktree the brief names. A read-only `cd <dir>` or `git -C <dir>` (status, diff, log, show) is not refused; a state-changing one is. Read-only forms: `git diff <a>..<b>`, `git diff --stat`, `git log <ref>`, `git show <ref>:<path>`, `git status`, `git blame`. No `git merge-tree`, `fetch`, `stash`, `checkout`, `worktree`: to judge a conflict, read both sides with `git diff` and report it as a risk.
