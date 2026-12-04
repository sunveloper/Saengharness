---
name: oil-motion-effect
description: "Design, implement and improve interface motion for web pages and apps: press and toggle feedback, state switches, overlay and page transitions, one-take continuous transitions, first-screen entrances, list add/remove, number changes, scroll and pointer choreography; first replace cheap default patterns, then audit with a script and look at frame-by-frame screenshots to judge feel. Use when the user asks to improve a website's or app's animation and motion, add transitions, improve feel, or find cheap-looking or janky motion; not for static layout (that is oil-ui) or animation that needs AI-generated video."
license: MIT
compatibility: "Companion motion skill for oil-ui; scripts need Node.js 22+, the motion check also needs a local Chrome, Chromium or Edge; no API key needed."
metadata:
  version: "0.34.11"
---

# oil-motion-effect

Companion skill to oil-ui, in charge of interface motion. What the page looks like is decided by oil-ui; how it feels when it moves, its rhythm and how to check it are this skill's job.

Motion does only four things: **feedback** (an operation gets a response), **origin** (you can see where things come from and go), **guidance** (the eye is led to the next step), **brand** (a moment unique to this product). Motion that cannot say which one it serves is not added.

When AI writes motion, what is missing is usually not principles but a few fixed default patterns. This skill first replaces those defaults, then checks the result with a script, slows the animation down and screenshots it frame by frame so you see the motion you made with your own eyes.

```bash
OIL_MOTION_EFFECT="<absolute directory of this SKILL.md>"
```

## Division of work with other skills

- **oil-ui also installed**: oil-ui's motion guidance says which three motions every interface builds first; this skill says how to build those three and what counts as good. When the two disagree, feel parameters, durations and checks follow this skill.
- **Motion that needs generated imagery, such as a character turning, a product exploding apart or a camera flying through a scene**: out of this skill's scope. With existing video or frame-sequence media, this skill handles only how the container, states and text around it work together; changes code can make precisely (translate, scale, mask, color change) are still done in code.

## First replace these default patterns

Default patterns for high-frequency parameters and curves:

| AI's default pattern | Change to | Check item |
| --- | --- | --- |
| Every section fades up on scroll entry | Keep it for the one or two spots that really need guidance; content pages show directly | `scroll-reveal-everywhere` |
| `transition: all .3s ease` | Write only the properties that change; translate and scale use a spring or an explicit ease-out | `transition-all` `default-ease` |
| Dialogs and menus grow from `scale(0)` or the screen center | Expand from the trigger's position, scale starting at 0.95–0.97, with opacity | `scale-from-zero` |
| Hover lifts 8px or more, scales above 1.05 | Lift 2–4px or only deepen the shadow; scale at most 1.03 | `big-hover` |
| A dozen first-screen elements queue in one by one | The hero arrives first, the first layer of content follows, total under 800ms, played only on first entry | `slow-entrance` `too-many-entrances` |
| Background floating, pulsing or flowing gradients loop forever | At most one, and it expresses a state (loading, recording, online) | `idle-loops` |
| Hover only, no response on press | Shrink to about 0.97 at once on press, spring back on release | `no-press-feedback` |
| Toggles and tab switches done with keyframe animation | State switches use transitions; rapid clicks continue from the current position | `not-interruptible` |

Default patterns for continuity, direction and accessibility:

| AI's default pattern | Change to | Check item |
| --- | --- | --- |
| Enter and exit equally slow with the same curve | Exit about 60–70% of enter, with an accelerating curve | Look at frames |
| Moving things by changing width/height or top/left | Use transform and opacity; tiny indicators are the exception | `layout-props` |
| Only the shape changed, yet old and new screens cross-fade | The frame morphs directly, content shows the new state at once | Look at frames |
| A new panel fades in from nowhere, states replace each other directly | Morph from an existing element; one surface changes all the way through | Look at frames |
| Every button bounces, particles everywhere | Keep highlights for the one or two most emotional spots | Look at frames |
| Page switches are hard cuts or whole-page cross-fades | Let the subject carry through both screens (one take) | Look at frames |
| The "reduce motion" setting is ignored | Translate and scale jump straight to the end; keep only fades | `reduced-motion-ignored` |

## Existing projects: one-sentence improvement

When the user only says "improve the animation design of our site", follow these five steps:

1. **Pick representative pages and open them locally**: start the dev server or open the build output, pick 2–5 representative pages by page type.
2. **Run `--audit` once each on desktop and phone**:
   ```bash
   node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <URL> --audit --out qa/motion-desktop
   node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <URL> --audit --viewport 390x844 --out qa/motion-mobile
   ```
   It finds dialogs, drawers, menus, dropdowns, tabs, accordions and first-screen buttons automatically, opens, closes and rapidly toggles each, and writes `motion-plan.draft.json`.

3. **Overlays must have motion**: **dialogs, drawers, bottom sheets and menus must have motion, a baseline requirement; check each one in depth and fix them all until ✗ is 0**; judge the rest item by item from the draft.
4. **Search the source for blind spots**: find overlays that appear only after login or in specific states, list add/remove, number changes and page switches, and write them into `motion-plan.json`.
5. **Implement and accept**: when the project already has a motion library (Motion, GSAP, etc.), keep using it; otherwise prefer the runtime [assets/motion-kit.js](assets/motion-kit.js). Finally run `--plan` to accept, and attach the before/after audit comparison to the delivery note.

## Main flow

### 1. List the motions

Before building, write a table, one motion per row:

| Trigger | Object | Purpose | Feel |
| --- | --- | --- | --- |
| Click "Save" | Button → checkmark | Feedback | snap |

By project type, look at these most important cards first:

| Project type | Cards to look at first |
| --- | --- |
| E-commerce | [Swallow (shopping bag)](references/patterns-delight.md#swallow-shopping-bag), [Scroll-driven shopping one take](references/patterns-one-take.md#scroll-driven-shopping-one-take), [List to detail](references/patterns-page.md#list-to-detail), [Bottom sheets and drawers](references/patterns-transition.md#bottom-sheets-and-drawers), [Pinch-zoom images](references/patterns-gesture.md#pinch-zoom-image), [Submit success](references/patterns-form.md#submit-success) |
| Back office and data | [Search: button grows into an input, then a results panel](references/patterns-one-take.md#search-button-grows-into-an-input-then-a-results-panel), [Upload: file block lands as a row, progress bar shrinks to a check](references/patterns-one-take.md#upload-file-block-lands-as-a-row-progress-bar-shrinks-to-a-check), [Sidebar collapse and expand](references/patterns-navigation.md#sidebar-collapse-and-expand), [⌘K command palette](references/patterns-navigation.md#k-command-palette), [Number roll](references/patterns-data.md#number-roll), [Chart first draw](references/patterns-data.md#chart-first-draw), [Data update interpolation](references/patterns-data.md#data-update-interpolation), [List add, remove and reorder](references/patterns-transition.md#list-add-remove-and-reorder) |
| AI chat | [Streaming reply appears token by token](references/patterns-ai.md#streaming-reply-token-by-token), [Thinking](references/patterns-ai.md#thinking), [Tool-call card expand and collapse](references/patterns-ai.md#tool-call-card-expand-and-collapse), [Code block appears](references/patterns-ai.md#code-block-appears), [Citation sources float up](references/patterns-ai.md#citation-sources-float-up), [Stop generating](references/patterns-ai.md#stop-generating) |
| Content and reading | [Cross-page view transition one take](references/patterns-one-take.md#cross-page-view-transition-one-take), [Player controls](references/patterns-media.md#player-controls), [Video cover to playback](references/patterns-media.md#video-cover-to-playback), [Sun turns into moon](references/patterns-delight.md#sun-turns-into-moon), [Image reveal](references/patterns-entrance.md#image-reveal), [Sticky header shrink](references/patterns-scroll.md#sticky-header-shrink), [Restore position on back](references/patterns-page.md#restore-position-on-back) |

Social, tool, landing-page and gamified projects:

| Project type | Cards to look at first |
| --- | --- |
| Social | [Red overflow bleed (like)](references/patterns-delight.md#red-overflow-bleed-like), [Water ripple (pop)](references/patterns-delight.md#water-ripple-pop), [Jelly settle](references/patterns-delight.md#jelly-settle), [Paper plane flies off](references/patterns-delight.md#paper-plane-flies-off), [Image viewer](references/patterns-media.md#image-viewer), [Pull to refresh](references/patterns-gesture.md#pull-to-refresh), [Long-press context menu](references/patterns-gesture.md#long-press-context-menu) |
| Tool apps | [Bottom tab bar switch](references/patterns-navigation.md#bottom-tab-bar-switch), [Tooltip](references/patterns-navigation.md#tooltip), [Multi-step form](references/patterns-form.md#multi-step-form), [Onboarding](references/patterns-form.md#onboarding), [Permission request](references/patterns-form.md#permission-request), [Swipe a list row left to reveal actions](references/patterns-gesture.md#swipe-a-list-row-left-to-reveal-actions), [Draggable snapping bottom sheet](references/patterns-gesture.md#draggable-snapping-bottom-sheet), [Edge back gesture](references/patterns-gesture.md#edge-back-gesture) |
| Marketing landing page | [First-screen choreography](references/patterns-entrance.md#first-screen-choreography), [Headline word-by-word reveal](references/patterns-text.md#headline-word-by-word-reveal), [Scroll-driven chapters](references/patterns-scroll.md#scroll-driven-chapters), [Pinned segments](references/patterns-scroll-story.md#pinned-segments), [Seamless marquee](references/patterns-text.md#seamless-marquee), [Card hover tilt and sheen](references/patterns-card.md#card-hover-tilt-and-sheen), [Restrained fluid gradient background](references/patterns-ambient.md#restrained-fluid-gradient-background), [Grain texture](references/patterns-ambient.md#grain-texture), [Aurora bands](references/patterns-ambient.md#aurora-bands), [Gyroscope tilt parallax](references/patterns-ambient.md#gyroscope-tilt-parallax) |
| Gamified and kids | [Streaks](references/patterns-game.md#streaks), [Achievement unlock](references/patterns-game.md#achievement-unlock), [Progress milestones](references/patterns-game.md#progress-milestones), [Success celebration](references/patterns-game.md#success-celebration), [Squash and stretch](references/patterns-delight.md#squash-and-stretch), [Liquid fill](references/patterns-delight.md#liquid-fill), [Star twinkle](references/patterns-delight.md#star-twinkle), [Card stack swipe away](references/patterns-card.md#card-stack-swipe-away), [Flip card (with sheen)](references/patterns-card.md#flip-card-with-sheen) |

- A new interface first builds three basic motions: feedback on the main action, the origin of one state switch, one entrance on first arrival; then pick one or two highlight moments for the page, see [references/patterns-delight.md](references/patterns-delight.md) and "Clever touches" in [references/feel.md](references/feel.md). For continuous transitions across states read [references/patterns-one-take.md](references/patterns-one-take.md); for whole-page transition trade-offs, scroll storyboards, input mapping and step-by-step gesture choreography see [references/principles.md](references/principles.md).
- The more frequent the operation, the shorter its motion, or none at all. When you don't know which operations are most frequent, ask the user; when you cannot ask, write your guess in the delivery note.
- Existing projects first take "Existing projects: one-sentence improvement" above, keep the existing motion variables, components and libraries, and change only what is broken or missing motion.

### 2. Set the feel

First confirm the project's stack, generate the matching syntax with `spring.mjs --tokens --format <stack>`, then read the matching section of [references/stacks.md](references/stacks.md).

```bash
node "$OIL_MOTION_EFFECT/scripts/spring.mjs" --tokens [--format css|tailwind|motion|react-spring|reanimated|gsap|swiftui|uikit|compose|flutter]
```

Write the output feel variables into the project; every motion picks only from these feels: `snap` (toggles, selection, small controls), `glide` (panels, drawers), `flow` (view switches, large movements), `pop` (only small things like badges and likes). When another feel is needed, compute it with `--response` and `--bounce`; never hand-write curves. How to derive feel from the product's material, and what duration and amplitude to use, see [references/feel.md](references/feel.md).

### 3. Implement from the effect library

Look up the element you are building in [references/patterns.md](references/patterns.md) (to find cards by the categories of external motion sites, GSAP, Motion and Codrops, see [references/coverage.md](references/coverage.md)), and read only the cards you need. Each card gives purpose, feel, parameters, code, common mistakes and the reduced-motion alternative. For recurring enter/exit, stagger, shared elements, clip morphs, number rolls, scroll progress, press feedback and follow-the-finger drag, prefer [assets/motion-kit.js](assets/motion-kit.js), see [references/kit.md](references/kit.md). Hold these rules while implementing:

- Animate only transform, opacity and clip-path (transition width/height only on very small elements); motion starts from where the user operated (set `transform-origin`).
- Business state updates at once, never waiting for the animation to finish; animations can be interrupted, and a new animation continues from the current position.
- Changes caused by one action move in the same direction; the hero moves first, things dragged along start 40–80ms later with smaller amplitude.

### 4. Check, and look yourself

```bash
node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <page path or URL> --action "click:<main button>" --action "hover:<card>" --action "spam:<toggle>"
```

- Every ✗ must be fixed; judge each ! item, and write the reason in the delivery note for those not fixed. The only exception: a plan item really driven frame by frame by script and reported as `plan-missing`; confirm against the frame images and state it in the delivery note, see "Limits" in [references/check.md](references/check.md).
- **Open every frame image with an image viewer**: does the hero move first, is the direction consistent, does anything fly in from a strange position, are there ghosting or jumps, does the end settle cleanly. The script only catches fixed faults; feel needs looking.
- Run once more on phone with `--viewport 390x844`. Parameters, the meaning and limits of each check item are in [references/check.md](references/check.md).

## Delivery

In the note attach: the motion list table, the feel variables used, the `motion_check.mjs` result (✗ is 0), frame image paths, and the interactions and devices not covered.
