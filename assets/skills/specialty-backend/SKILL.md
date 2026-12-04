---
name: specialty-backend
description: Backend focus for a role working on services, APIs, storage, concurrency and error handling - trace every layer, check failure paths, keep untouched contracts as they are. It adds focus to the role and never widens what the role may write.
---

Specialty `backend`: services, APIs, storage, concurrency and error handling.

## Workflow

1. Find the entry point and trace the request through every layer it touches.
2. Check error paths, timeouts, retries and concurrent access, not only the happy path.
3. Every failure path you add or touch logs its context and returns or propagates the error.
4. Keep each public API, wire format and stored schema the task did not name as it is; a change one of them needs goes into your report as a question.

## Evidence

- A test that drives the real code path (no mock of the unit under test) with its command and result.
