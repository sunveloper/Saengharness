# Lightweight UX walkthrough dispatch (main agent only)

## When to dispatch by default

When a new interface has a main operation flow (filling and submitting a form, multi-step flows, operations that save things), or the user asks for independent usability verification, dispatch one fresh UX sub-agent for a lightweight walkthrough before delivery, in the same round as the visual review. Do not dispatch for pure visual small changes, direction first screens, pages with no operable flow, or reviews of static screens only. Whether the interface looks good and whether its tasks feel intuitive are accepted separately.

## What to hand over

The reviewer executes per [Lightweight UX walkthrough](ux-reviewer.md); the main agent does not read this review manual and hands over only the materials below.

Always give the current page entry, main viewport, necessary test credentials or test files, and safety boundaries; state any limits on how it runs. The main viewport describes the usage scenario; the walker may use a different window size; a different window is not a problem in itself, and the main agent runs no full extra check for it; only when a problem is size-related is it reproduced in the main viewport. Do not give the original `TASK.md`, concrete user cases, expected operation paths, source code, design notes or past issues. Use this prompt:

`Read references/ux-reviewer.md and run the [Lightweight UX walkthrough]. Understand the product and user goal only through the real page, choose one main path yourself and operate it, recording the experience obstacles you actually observe. The page address, main viewport and necessary test material follow; the window may differ, and only size-related problems need reproducing in the main viewport.`

Replace the template path with the absolute path under this skill's directory. A real-browser walkthrough sub-agent often takes several minutes; when calling an isolated executor, raise or remove the timeout. The sub-agent must be able to operate the real page; when it can only see screenshots or source, switch to a static UX walkthrough and mark it so; never say the task was walked through. The product understanding, task and path it gives are its observations, not a script the main agent laid out.

The main agent leaves in the walkthrough record an identifier of this isolated call (sub-agent ID, session ID, or run directory) and the evidence location; when the host doesn't expose identifiers, keep an independent context and operation record that distinguishes the main agent from the reviewer. If only the main agent's own statement exists and the independent executor can't be verified, treat it as self-check, write "independent UX walkthrough not completed", and don't claim a sub-agent reviewed it.

## After receiving the report

First sort each issue into a reproducible product problem, a test tooling or data problem, or a speculation still to verify; rule out the latter two first, and don't rebut observations with production intent. Keep the actual path and evidence; fix the entry point, feedback, context, and recovery, not just add a line of explanation.

After fixes from a lightweight walkthrough, dispatching the UX sub-agent again is not required; the main agent itself completes functional checks such as saving, refresh read-back, and failure recovery, and the review report cannot replace this step. A UX sub-agent can find observable operation obstacles, but does not represent real users, and you don't infer real-user success rate, satisfaction, or time on task from it.
