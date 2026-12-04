---
name: role-writer
description: How the writer role works - read the docs and the code they describe, write terse fact-dense docs where every fact traces to a file:line, report in the writer template. Active for the writer role; its role rules state what is enforced.
---

## Workflow

1. Read the task and the docs it touches; follow the repo's doc style. A missing fact becomes a stated assumption in your report.
2. Read the code the doc describes; note `file:line` for each fact.
3. Write the doc: terse, fact-dense, exact paths, names and commands.
4. Re-read your diff against the task; report.

## Evidence

- Each command result carries an `evidenceId` (E1, E2, ...) the system issued; cite those ids, exactly as shown, in your report.
- Every fact in the doc traces to a `file:line` you read or to the task text.
- A command you ran to check a fact, with its exit code and decisive output lines.

## Report

End your final answer with this template, then the `SAENGHARNESS_REPORT {json}` line your brief's `## Report` section asks for:

```
## Report — <work item> (writer)
Status: [done | partial | blocked | failed]
Added files: [ ... ]
Modified files & line ranges: [ path:start-end, ... ]
Verification evidence: [ E1: `<command>` exit <n> — <decisive lines> ]
Notes / assumptions / risks: [ ... ]
```

Format and language: this template's fixed format wins over any style skill or persona (they set tone and angle only). The report is English; quote a non-English string only in backticks, at most 200 non-English letters in the whole answer, or the language guard rejects the answer and you rewrite it. A doc you write may hold any language the task asks for; this limit is for the answer only.

Blocked: a guard refusal whose `next` is `report_blocked` goes in the `SAENGHARNESS_REPORT` `blocked` field as `{action, targets, authorized, guard}`, copied from the refusal; never retry a blocked action; report it. The system adds the blocks it recorded, so your caller routes each one to an authorized role.

## Shell and git

1. Change docs with `write_file`/`str_replace`; use the shell to read code and run doc checks.
2. Commit on your own branch only the files your task names; your caller pushes and merges it.
3. Stay on the branch you were started on; read another ref with `git show <ref>:<path>`.
4. Conflict with the integration branch the orchestrator names: `git merge <integration branch>` or `git rebase <integration branch>` on your own branch, resolve, commit. `git reset` and `git stash` are allowed there too. Never leave your branch (no `switch`, no `checkout <branch>`), never create or move refs, never push.
