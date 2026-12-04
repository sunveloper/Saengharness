---
name: oil-ui
description: "Design, improve and review the interface of websites, web pages, landing pages, apps, dashboards, admin panels and UI components: explore design directions, build a side-by-side style comparison page on request, check design-spec (DESIGN.md) conflicts, and refine visual hierarchy against real screenshots; delivers a comparison page, design notes, mockups or a runnable interface as asked. Use whenever the user asks to build, create, redesign, polish or review a web page, site, app screen or UI. Design judgment only: not for pure business logic, API work, code cleanup with no visible change, or routine edits whose change is already fully specified (change copy, adjust a count, delete a named element, reuse an existing style, even when worded as 'improve')."
metadata:
  version: "0.34.11"
  upstream: "https://github.com/oil-oil/oil-ui; English translation embedded in Saengharness, update check, paid image service and Pro prompts removed"
  compatibility: "Host-neutral text workflow; needs no other skill or specific model. The optional style comparison page generator needs Python 3.10+ standard library and a modern browser; the local screenshot, media curation and image prep scripts need Node.js 22+ (screenshots need a local Chrome/Chromium/Edge, screen recording optionally uses ffmpeg). Real visual acceptance needs image viewing; interaction acceptance needs an operable environment; independent review needs an isolated-context executor that can view images."
---

# oil-ui

Interface and UI/UX design workflow for AI coding agents: establishes a clear visual north star, builds side-by-side direction comparisons on request, audits `DESIGN.md` conflicts, and polishes websites, apps, dashboards and components against real-browser screenshots.

First settle a one-sentence design north star, then pull composition, typography, color, media and interaction toward it, to make an interface recognizable at a glance. Restraint means keeping the strongest choices and deleting elements that contribute nothing, not grinding every style down to the middle. Whether the interface looks good and whether its tasks work are accepted separately.

Read little, check strictly: common tasks read only this file and the [Light path](references/light-path.md); read the other references only when a case named below comes up; the floor is held by the screenshot tool's checks and one round of independent review. Methods, review protocol and tools are all in this directory; no other skill needs loading. Relative links and paths (`references/`, `scripts/`, `assets/`) resolve from this skill's directory: `${CLAUDE_SKILL_DIR}` (written `<skill>` below). Implement the frontend by the project's own conventions.

## 1. Explore and converge on a direction

- Read only the pages and material relevant to the task; do not read the whole project first. Ask once, all together, only when missing information would change the core direction and cannot be inferred; decide reversible details yourself and state your assumptions.
- Write replies, design notes and delivery notes in the user's language; write interface copy in the language the product addresses its users in, following the user when unspecified.
- The brand, references, page structure and interaction constraints the user settled come first. When the project's design documents (including the visual paragraphs of agent instruction files) conflict with each other or with the code, do not try to satisfy all of them: say which one you will follow when confirming the direction; with no confirmation step, write it in the delivery note. Tell apart whether the user wants to borrow a style, redesign, or reproduce exactly; never swap the goal yourself.
- Design notes, mockups, prototypes and a runnable product are different deliverables: when the user wants only a review, change no files; when they want only a design, do not touch business code.
- For a new interface, multi-direction exploration or an existing-interface redesign, check whether the host has native image generation. When it does and a generated design draft would help, read [Image ideation and reproduction calibration](references/image-ideation.md); use only services the task already authorized. Without image generation, do not ask; write code directly.
- When multi-direction candidates, process screenshots or intermediate media must be kept, place them per [Task workspace](references/workdir.md); when building a single page directly or changing existing code, write the target files and pre-create no process directory.

## Choose the scope

| Current scope | Path |
| --- | --- |
| Small change: the user named the element and the change, e.g. change copy, adjust a count, delete a named element, or "make the save button green", "more spacing here" | Change it directly, deliver in one or two sentences; no inventory of the current state, no direction, no review. For copy, count or reusing an existing style, deliver once changed; for color, spacing or style changes, look at the changed spot and its neighbors in the target viewport. "Feels off / ugly / could be better" with nothing named is not a small change |
| New interface; the user already chose a direction, or this continues a confirmed direction | [Light path](references/light-path.md); write step 1's "direction" line per the page type in the next section. When the direction was not confirmed by the user and building directly was not authorized, stop after sending the proposal in step 1; when continuing a confirmed direction, check only the affected areas and states |
| An explicit request to compare design directions or layouts | Layer [Explicit exploration](references/task-explore.md) on the original task; the count follows the user, three by default only when unspecified |
| A single component to polish to the extreme or make distinctive | Take the light path scoped to this component, one direction only: pick one visual hero first, take colors from it, concentrate effort on the moment of the main action |
| Implement a prototype the user approved as real project code | The prototype is only the visual standard: no iframe embedding, no copying its styles and scripts wholesale into the project; implement with the project's existing components, style variables and component library, never adding a second library of the same kind |
| Improving UI, changing a flow or adding a feature in an existing project | First tell which one the user wants: a UI refresh may revisit visual defaults that formed by accident, brand assets stay; flow changes and new features keep the existing visuals and skip visual direction exploration. Inventory existing pages, design tokens and shared components, keep baseline screenshots, fix at the source |
| Tidy up or consolidate the project's design spec: several design docs conflict, docs and code disagree, or a spec must be distilled from existing pages | List the spec files found and where they conflict, hand that to the user; never merge, rewrite or delete these documents on your own |
| Screenshot reproduction | "Exact reproduction" in [Layout and viewport](references/layout-and-viewport.md), then enter at light path step 2 |
| UI/UX review | Read [Read-only review](references/task-review.md), stop after delivering evidence and recommendations; generate no new direction, enter no fix loop |

## Page type

Choose by this page's actual task; words like "App" or "SaaS" do not decide the type. It decides what light path step 1's "direction" line must add:

| The page's actual task | What to add |
| --- | --- |
| Persuasion, brand expression, launch or exhibition | Pick one first-screen skeleton from [Persuasion skeletons](references/direction-persuasion.md); write copy only after the skeleton is set |
| Tools and back offices that work on objects; pages for browsing and picking content | The first screen is the first row of content or the workspace itself: the header compresses to one line, the first row of content appears whole on the first screen, no first-screen slogan and no paragraph explaining the page |
| Mini-games, lucky draws, timers/idle growth or strong-feel controls | First read the object and state inventory in [Play](references/play.md) |

## When to go deeper

On the light path the main agent decides the direction itself, builds only one, dissects no benchmarks and dispatches no concept sub-agent. Go deeper only in the cases below; going deeper changes only how step 1 is done; implementation, screenshots, review and delivery stay the same.

| Case | Go deeper into |
| --- | --- |
| The user wants to compare directions or layouts | [Explicit exploration](references/task-explore.md); direction cards and the difference check per [Design direction](references/design-direction.md) |
| The user wants a more distinctive direction, is unhappy with the first direction, or explicitly wants to spend more on settling the direction | "Start directions from a generative engine" in [Design direction](references/design-direction.md): fresh sub-agents produce concepts, the main agent chooses, another reviewer gatekeeps |
| The user named products to benchmark against, or asked to see how the category does it first | "Identify the category, dissect benchmarks" in [Design direction](references/design-direction.md); get real screens before dissecting |

## Read on demand

Read only when the page contains what the left column names, or review points out this kind of problem; never read ahead.

| What showed up | Read |
| --- | --- |
| Unsure about type, color, hierarchy or icons, or review points out hierarchy and readability problems | [Visual language](references/visual-language.md) |
| Images are needed: choosing media, generating images, joining images with the page, 3D and video | [Media](references/media.md) |
| Generate a UI design draft first, then implement | [Image ideation and reproduction calibration](references/image-ideation.md) |
| Motion feel, interface transitions, durations | [Motion](references/motion.md) |
| Scroll motion for landing, brand, launch and exhibition pages: content-driven section entrances and at least one scroll-driven narrative passage | [Scroll narrative](references/scroll-narrative.md) |
| Cross-device viewports, touch sizes, narrow-screen dialogs and keyboard covering | [Layout and viewport](references/layout-and-viewport.md) |
| Other screenshot tool uses, searching and downloading media, contact-sheet comparison | [Tools](references/tools.md) |

When showcasing features or business evidence, first judge whether the content suits cards: a page that builds atmosphere through large images and continuous layout gets no forced cards. Detailed design rules for forms, complex states and overlays are not in this version; when the project or host has such guidelines, follow them.

## Review and delivery

Light path step 4 chooses the review by the change; the reviewer reads the review standard, the main agent only hands over material:

| Change | Review |
| --- | --- |
| Comparison page during direction exploration | Give it to the user first; first screens and layout variants get no visual reviewer unless the user asks |
| New interface or overall redesign, after the direction is chosen | Dispatch one round after the representative page is done and its screenshots self-checked, a single page included; fix the issues before delivery; out of 10, report the score and remaining gap |
| Polishing an existing interface across a whole page or more, or a request only to review an existing interface | Per "existing-interface polish review", one round, no score |
| Small change, local low-risk edit | The main agent looks itself, no reviewer |

- When the page has a main operation flow, run the UX walkthrough per [Lightweight UX walkthrough dispatch](references/ux-review.md): give no concrete user case or expected path; let the walker infer the goal from the real page and walk one main path. After fixes, the main agent verifies function; another dispatch is not required.
- When the style starts drifting and feedback goes back and forth, keep the most fitting version and explain the trade-off; list required features not done as they are.
- When building in parallel, split by independent pages, media or directions; never let several executors edit the same shared styles at once.
- When copy is vague or reads unnaturally: if the host has [oil-tone](https://github.com/oil-oil/oil-tone) installed, use it for paragraph text such as headings and descriptions; otherwise fix it by this skill's rules first. Buttons, labels and error messages still follow this skill's rules.

### What you can do next

At the end of the delivery note, list what the user can choose to do next. Skip it for small changes, when this turn stops at a confirmation point, when the user already said the next step, or when unattended.

- At most three, numbered; mark the first "recommended"; end with one sentence: "Reply with a number, or just say what you want changed." List only things doable now and not done yet, picked from the table below; engineering tasks such as wiring a backend or real services go under "what was not done".
- Each item says in one sentence what it delivers and what it costs: more time, more tokens, which files it creates or changes, whether it uses image-generation credits. When the cost was not measured, say it roughly; never invent numbers.
- Use the user's words, no step numbers and no terms from this skill. Example: "Build the other pages (recommended): reuse this page's navigation, colors and components; creates new page files."

| Just finished | Candidate next steps |
| --- | --- |
| One direction's first screen | Build the full page; compare with another direction; generate a design draft first, then implement |
| A page or core flow | Build other pages on this one; add motion; compare with another direction |
| A read-only review | Change the two or three most important recommendations |

## Capability limits

When images cannot be viewed, state "actual visuals not verified" and give no visual score; without a runnable environment, never say interactions passed. When the user wants a runnable interface but only a plan can be delivered, mark the unfinished parts. When images cannot be generated, use suitable media at hand, or deliver a media requirements list plus a usable placeholder version. Use only services the task already authorized; never connect paid services yourself; without network access use existing references and state the source.
