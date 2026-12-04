# Light path

Take this path when building one page or one flow: a new single page or single flow, continuing a direction already set, or a redo scoped to a whole page. Read only the entry, this file and the one or two files the entry names for this kind of page; read the references in the entry's "Read on demand" table only when the matching case comes up, never ahead.

When the user wants to compare several directions or layouts, or push the concept and main visual to the extreme, go deeper per the entry; going deeper only changes how step 1 sets the direction; steps 2–5 stay the same. When the task belongs to another row of the entry's path table, follow that row.

## 1. Write six lines before building

Write them in the reply or design note, not a separate document. Each line states a concrete choice; a line you cannot fill with a concrete choice is what this page has not thought through yet.

1. **User and task**: who, on what device, coming to do what. Fix one main viewport.
2. **Hero and main action**: one hero and one main action for the first screen and each key state; state how the other actions are demoted.
3. **Baseline and departure**: the structure users already expect in this category, used as is; then which spot this page does not follow, and the reason that comes from this product. With no reason, do not depart.
4. **Direction**: one sentence on the first-glance feeling and what the whole page revolves around. When the file the entry names for this kind of page asks for another artifact, write it under this line.
5. **Typefaces, color, main visual**: the concrete families and weight relations; what the background, accent and the selected and stroke colors derived from them are, and what in this product the colors come from; which image or graphic the main visual is, and whether it comes from the project, public media, generation or code.
6. **Motion and states**: how the main action's feedback, one state switch and the first entry move; which states the main flow passes through, e.g. empty, loading, error and success.

When the user or you say words like "premium", "minimal" or "refined", first turn them into a visible decision in one of the lines above; if they cannot be turned, they are not a reason.

When the user must confirm, compress lines 2–5 into three or four lines, send them and end this turn; when the user said "you decide", "just build it", or the run is unattended, keep building after writing them. Confirm only this once in the whole run. When the user only wants to see the first screen first, build only this direction's first screen.

## 2. Implement

- First finish the main states of this page or flow, then think about other pages. The main flow reaches a result from its entry; never build only one pretty default state.
- When a key asset is needed, choose or make it first, then arrange text and actions around it; never add images after the layout is filled.
- **Group with space first, lines last.** Items in one group sit close, groups keep apart; when still unclear, separate by type size or weight, and only then by background. Keep lines and frames for clickable whole cards, inputs and panels that need to float: no framed blocks inside a framed area, no lines where whitespace already separates, never two dividers for one separation.
- Fix color, type size, spacing and corner radius as a small set of variables first and reference them everywhere after. In an existing project use its variables, components and libraries, fix problems at the source, and do not mix unrelated code refactoring in.
- Write content as the real product would: names, numbers and times have long and short values; buttons say what happens when pressed. Mock data, unwired actions and generated images go in the delivery note, not on screen; never fake sales, reviews or metrics.
- A standalone sample with no engineering constraints uses one `index.html` with styles and scripts inside.

## 3. Screenshot, look, fix

Batch changes before capturing, not one capture per change:

```text
node <skill>/scripts/shoot.mjs index.html --size desktop,mobile --out shots
```

When building only one end, capture only that end with `--size desktop` or `--size mobile`. To see the screen after an operation, add `--steps "name: click .open; fill #name text"`, one image per group. When the host provides the dedicated screenshot tools listed under "Host tools" in [Tools](tools.md), use the host's; a generic browser screenshot tool cannot replace it because it lacks the checks below. Other uses are in that file and `--help`; look them up when needed.

- **Fix every item the tool reports.** It checks console errors, horizontal overflow, failed images, text contrast, too-small text, too-tight line height, content stuck transparent, inputs that trigger page zoom on phones, dialog buttons that need scrolling to reach, and too much grouping by borders. The standards live in the tool, no need to memorize them; API errors unrelated to the screen go in the delivery note; do not change business code for them.
- **Look at the images yourself once the hints are cleared.** Can you name the hero and main action within three seconds; do multi-line headings, body text and narrow-screen wrapping overlap, get clipped or leave orphans; is the main action inside the viewport on phones. A saved screenshot does not mean it was looked at.
- **For interfaces that save things, walk save, refresh, read back once, then a failure.** When the project already has an interaction check script, run it yourself before delivery.
- Run only the project's typecheck and lint; run a production build or the full test suite only when the user asks.

## 4. One round of independent review

For a new interface or overall redesign, after self-checking the screenshots, dispatch one sub-agent with no build history for one round, a single page included, handing over per [Visual review dispatch protocol](visual-review.md). When the page has a main operation flow (filling and submitting a form, multi-step flows, operations that save things), dispatch one more per [Lightweight UX walkthrough dispatch](ux-review.md) in the same round.

Fix down the report from the item with the largest impact. Whatever category a problem falls in, read the matching reference from the entry's "Read on demand" table then, and fix. Afterwards look at the affected screens again yourself.

When the host cannot dispatch sub-agents, or has no executor that can view images, self-check against the screenshots and state "not independently reviewed" at delivery. Small changes get no dispatch.

## 5. Deliver

The delivery note states five things: the chosen direction and why; what changed, what was not done and why; which motions were built; the review result and how the main issues were handled, or why none was dispatched; where the evidence files are. When a process directory was created, check the final changes per [Task workspace](workdir.md); never carry process files into the formal deliverable, nor write them into the skill install directory.

Finally list next steps per the entry's "What you can do next".
