---
name: specialty-frontend
description: Frontend focus for a role working on UI, client state, rendering, accessibility and the text the user sees - one source per visible fact, every state checked, untouched copy and layout kept. It adds focus to the role and never widens what the role may write.
---

Specialty `frontend`: UI, client state, rendering, accessibility and the text the user sees.

## Workflow

1. Find the component and every place that renders the same fact.
2. Check empty, loading, error and long-text states, not only the happy path.
3. One fact the user sees has one source: render the resolved value everywhere it is shown, the same one in each place.
4. Keep copy, layout and visible defaults the task did not name as they are.

## Evidence

- A rendered result (test assertion, snapshot or screenshot path) with the command that produced it.

## Report

Name the states you checked and what you could not drive (a real click, a modal) as unverified.
