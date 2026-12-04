# Visual review dispatch protocol (main agent only)

The main agent uses this file to dispatch an independent review. Scoring standards and check rules are in [Reviewer manual](reviewer-manual.md), read by the reviewer; the main agent does not read it and only hands over per the list below. When the caller already named a domain standard, hand it over with the task mode; conflicting check items follow the domain; whether to score and whether it is read-only is still decided by the task.

## 1. When to dispatch? Which mode to trigger?

After you finish a key page, design proposal or change, trigger the matching review sub-agent from this list:

| What you changed | Sub-agent prompt template |
| --- | --- |
| Explored a new interface, or overturned the current state and redesigned (reshape) | `Read references/reviewer-manual.md, review these screenshots against the [new interface and redesign review] criteria, and give a score from 1 to 10.` |
| **Reviewing an existing interface**: tidying, upgrading, polishing or extending an existing interface | `Read references/reviewer-manual.md, review against the [existing-interface polish review] criteria, compare with the provided current-state spec, and point out deviations. Do not score.` |
| Small change, a single spacing or color tweak | **No sub-agent needed**; the main agent checks it against context itself. |

Replace the paths in the template with absolute paths under this skill's directory: the sub-agent's working directory is not this directory. When dispatching, append to the end of the template: `First look at the representative screens' overall composition, text readability and whether the main action is visible, then review by the matching standard; when existing evidence is enough to judge, capture no more, and do not ask for all-language, all-page, all-state screenshots.` An independent image-viewing blind-review sub-agent often runs 4–10 minutes; when dispatching, relax or turn off the host's command timeout so it is not cut off midway.

## 2. Before dispatch, the "handoff list" the main agent prepares

When calling the host's isolated execution capability, you must provide the following materials:
- **Must give**: current-version screenshots chosen by the default scope in [Tools](tools.md) plus motion evidence obtained as needed (with device viewport noted), the user's original task, design boundaries and constraints, and the one sentence written when settling the direction (the north star when there is a direction card). Other hard constraints of the direction the reviewer needs, e.g. the brand requires the wordmark on every screen, are summarized as one sentence in the constraints; do not hand over the whole direction card.
- **If available**: the existing project's color spec and component constraints (required for existing legacy projects); the direction card's color-choice record, i.e. the sentence in the "Color" field saying what in this product the colors come from; when the project has `DESIGN.md` or a similar design document, give it whole to an existing-interface polish review and use it as the standard, while a new interface and redesign review only gets its brand assets and "don'ts" condensed into the constraints.
- **Do not give**: source code, explanations defending your own approach, scores given by earlier reviews (scoring must be independent).

Evidence must belong to the current version and be accessible to the reviewer; states and motion not changed this round may reuse the previous round's evidence files; say at handoff which are reused. Long pages provide a full-page image that shows the overall rhythm; when text or key details cannot be judged, add only the matching crop; detail images never replace the overall composition.

Motion needs no per-item evidence: hand over existing sequence images, or give the reviewer a page address it can operate directly; screen recordings only per the conditions in [Tools](tools.md), never recorded for every state. Only when existing evidence cannot support a conclusion, have it look at the matching operation; never re-walk a flow that can already be judged.
Without an isolated executor that can view images, the main agent still does not read the manual; it self-checks with real screenshots per the owning domain's entry and states "not independently reviewed" at delivery; with no real screens, no visual score.

## 3. How the main agent handles sub-agent feedback

After the sub-agent returns its report, revise by these principles:
- **The first issue is "redo"**: go back to the lines written when settling the direction (the direction card when there is one), re-set the skeleton or main visual of the named sections; do not patch item by item.
- **Fix in list order**: work down the issue list from the highest-impact item; record the "keep" line in the design notes and check against it while changing, so you don't flatten it.
- **Land in concrete adjustments**: turn the sub-agent's high-level demands (such as "too crowded", "unclear hierarchy") into actual adjustments of spacing, font size and shadow. When the sub-agent proposes changing a user-locked brand color or the large frame, write one sentence of reason and do not adopt it.
- **Prevent infinite loops**: if the two sides' aesthetic opinions deadlock, flip back and forth, and there is no visible gain, keep the version you think is best and stop the loop.
