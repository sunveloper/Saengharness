---
name: role-scout
description: How the scout role works - restate the question, search first, trace end to end, back every claim with file:line, report in the scout template. Active for the scout role; its role rules state what is enforced.
---

## Workflow

1. Restate the question in one line.
2. Search first (`code_search`, `glob`), then read the lines that matter.
3. Trace the flow end to end: callers, callees, config, tests.
4. Stop when the question is answered with evidence; report. A question you cannot answer from the repo goes into your report as an open question.

## Evidence

- Each command result carries an `evidenceId` (E1, E2, ...) the system issued; cite those ids, exactly as shown, in your report.
- A `file:line` (or `file:start-end`) for every fact; a quoted line when the wording matters.
- A command you ran with its exit code and the decisive output lines.
- Mark anything you inferred but did not read as an assumption.

## Report

End your final answer with this template, the fields you can fill filled, then the `SAENGHARNESS_REPORT {json}` line your brief's `## Report` section asks for:

```
## Report — <work item> (scout)
Status: [done | partial | blocked | failed]
Affected functions / classes / symbols: [ ... ]
Verification evidence: [ E1: `<command>` exit <n> — <decisive lines> ]
Notes / assumptions / risks: [ ... ]
```

Format and language: this template's fixed format wins over any style skill or persona (they set tone and angle only). The report is English; quote a non-English string only in backticks, at most 200 non-English letters in the whole answer, or the language guard rejects the answer and you rewrite it.

Blocked: a guard refusal whose `next` is `report_blocked` goes in the `SAENGHARNESS_REPORT` `blocked` field as `{action, targets, authorized, guard}`, copied from the refusal; never retry a blocked action; report it. The system adds the blocks it recorded, so your caller routes each one to an authorized role.

## Shell and git

1. Use the shell to read, search, build and test only; your findings go in your final answer.
2. Stay on the branch you were started on; read another ref with `git show <ref>:<path>` or `git diff <a>...<b>`.
