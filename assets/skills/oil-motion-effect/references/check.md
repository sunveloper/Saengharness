# Motion check

Main entry: [SKILL.md](../SKILL.md). Read when running `motion_check.mjs` and reading its report and frame sheets.

## Running

```bash
# For an existing project, run the automatic audit first; it writes motion-plan.draft.json
node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <page path or URL> --audit --out qa/motion

# Check given actions, timelines or scroll ranges
node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <page path or URL> --action "click:#save" --action "hover:.card" --action "spam:.toggle" --timeline "4000@#carousel" --scroll-film "#story" --out qa/motion

# Accept item by item against a motion plan
node "$OIL_MOTION_EFFECT/scripts/motion_check.mjs" <page path or URL> --plan motion-plan.json --out qa/motion
```

| Option | Effect |
| --- | --- |
| `--audit` | Existing-project audit: finds the page's dialogs, drawers, menus, dropdowns, tabs, accordions and first-screen primary buttons, opens, closes and rapidly toggles each within 60ms, checks enter/exit and accessibility state in depth, and writes `motion-plan.draft.json` in the output dir |
| `--plan motion-plan.json` | Runs each trigger in the motion plan JSON and accepts animation presence, feel duration limit, press feedback, highlight count and "reduce motion" behavior |
| `--timeline 6000[@selector]` | Screenshots continuously in real time for the given ms (max `20000`; optional `@selector` crops to the target element), for autoplay, carousels and timer-driven animation; repeatable |
| `--scroll-film selector` | 12 frames across the target element's scroll travel from `0%` to `100%`, then 1 frame scrolled back to `50%` (13 in total), checking that scroll-driven animation and one takes advance and retrace; repeatable |
| `--action "click:selector"` | Click, also checking whether anything changes at the moment of press; may be given several times, run in order |
| `--action "hover:selector"`, `"unhover"` | Hover, move away |
| `--action "spam:selector"` | 5 rapid clicks, checks whether the animation can be interrupted |
| `--action "key:Escape"`, `"scroll:1200"`, `"wait:500"` | Key press, scroll to a position, wait |
| `--viewport 390x844` | Change viewport, default 1440x900 |
| `--slow 10` | Slow-down factor for frame screenshots (`--timeline` and `--scroll-film` record by real time / scroll position, not slowed) |
| `--no-scroll`, `--no-reduced` | Skip the scroll check, skip the "reduce motion" check |
| `--json` | Machine-readable output |

Exit codes: 0 no serious issue, 1 serious issues, 2 usage or runtime error. Can go straight into CI.

Actions run in order on the same page and earlier results affect later ones: open a dialog and then hover a card, and the hover lands on the dialog. Check interactions that need separating in two runs.

## Motion plan `motion-plan.json`

`--audit` writes `motion-plan.draft.json` in the output dir. Delete secondary buttons that need no motion, add conditional overlays, list add/remove, number changes and view switches found by searching the source, save as `motion-plan.json` and hand it to `--plan` for acceptance:

```json
{
  "items": [
    { "name": "Dialog/drawer: edit profile", "trigger": "click:#edit-profile", "purpose": "origin", "feel": "glide" },
    { "name": "Tabs: billing details", "trigger": "click:#tab-billing", "purpose": "origin", "feel": "snap" },
    { "name": "Primary button: save", "trigger": "click:#save-btn", "purpose": "feedback", "feel": "snap" },
    { "name": "Purchase complete celebration", "trigger": "click:#pay-btn", "purpose": "brand", "feel": "pop", "highlight": true }
  ],
  "timelines": [{ "ms": 4000, "focus": "#hero-marquee" }],
  "scrollFilms": ["#onetake-section"]
}
```

- `name` (required): name of this motion.
- `trigger` (required): triggering action, same format as `--action` (`click:selector`, `hover:selector`, `unhover`, `spam:selector`, `key:Escape`, `scroll:pixels`, `wait:ms`).
- `purpose` (required): one of `feedback`, `origin`, `guide`, `brand`. `feedback` actions also check for visual feedback at the moment of press.
- `feel` (optional, default `"glide"`): `snap` (limit 350ms), `glide` (limit 650ms), `flow` (limit 750ms), `pop` (limit 500ms), `out` (limit 300ms), `exit` (limit 300ms) or `none`.
- `highlight` (optional, default `false`): whether it is a highlight moment; `true` relaxes the duration limit to `1200ms`, but at most 2 per page are allowed.
- `timelines` / `scrollFilms` (optional): real-time timeline recordings and scroll-progress recordings run with the plan.

## What it does

1. **Reads stylesheets**: finds `transition: all`, default `ease`, keyframes scaling from a very small size, oversized hovers, transitions over 600ms, endlessly looping animations, and whether there are "reduce motion" rules.
2. **Loads the page with animations slowed**, recording duration, delay, curve and animated properties of every first-screen animation, and captures frame sheets.
3. **Scrolls down screen by screen**, counting how many fade-in animations scrolling triggers.
4. **With `--audit`, audits components automatically**: finds the page's overlay triggers (at most 12), tabs (at most 4 groups), accordions (at most 4) and first-screen primary buttons (at most 6), actually opens, closes and rapidly toggles each within 60ms, records open/close frame sheets and exports `motion-plan.draft.json`. Buttons labeled "log out" or "sign out" are not clicked (they would leave the current state); a component not found because of earlier actions is recorded as `audit-skipped` and testing continues. Before clicking it waits briefly without acting; layers that appear on their own in that window (autoplaying demos, carousels, banners) and layers more than one screen from the viewport are not treated as the overlay this click opened. **The audit only recognizes overlays floating over the page**: inline confirmation areas, forms, banners, list add/remove and number changes are invisible to it and must be added to the motion plan by the source search in "Existing project: one-line improvement".
5. **Runs each `--action` or `--plan` item**, recording triggered animations, end time and press feedback, with frame sheets; records continuous pictures for `--timeline` and `--scroll-film`.
6. **Reloads with "reduce motion" on**, rechecking whether the first screen, overlays found by `--audit` and every `--plan` action still translate or scale.

## Checks

| Code | Level | Meaning | How to fix |
| --- | --- | --- | --- |
| `scroll-reveal-everywhere` | ✗ | 4+ sections fade in on scroll at 3+ positions | Keep it for the one or two places that really need guidance |
| `reduced-motion-ignored` | ✗ | Translate or scale remains with reduced motion on | Go straight into place under `prefers-reduced-motion: reduce`, keep only fades |
| `slow-entrance` | ✗ / ! | First-screen entrance over 1500ms / 900ms | Fewer entering elements, shorter intervals, total within 800ms |
| `scale-from-zero` | ✗ / ! | Large elements scale out from below 0.5× / some keyframes scale from very small | Start at 0.95–0.97, together with opacity |
| `overlay-no-enter` | ✗ | The audit found dialogs, drawers or menus opening with no animation, flashing in | Open with `enter()` or a CSS `opacity + scale(0.96→1) + translate` transition |
| `overlay-no-exit` | ✗ | The audit found overlays vanishing on close with no exit animation (common with `display: none` or removing the node directly) | Hide with a delayed `visibility`, or `await exit(el)` before setting `hidden` / `remove()` |
| `overlay-scale-zero` | ✗ | The audit found overlays scaling out from almost 0 (`< 0.5`) size | Start at `0.95–0.97`, with opacity and a small offset toward the trigger |
| `overlay-rapid-stuck` | ✗ | The audit found an overlay stuck open after closing within 60ms of opening | Keep enter/exit interruptible at any time (e.g. `enter`/`exit` in `motion-kit.js` or CSS `transition`); never lock state with uncancellable timers |
| `overlay-reduced` | ✗ | With "reduce motion" on, the audit found overlays still translating or scaling | Under `prefers-reduced-motion: reduce` remove overlay translate and scale, keep only opacity fades |
| `overlay-script-driven` | ! | The audit found overlay enter/exit driven by script each frame (hand-written `requestAnimationFrame`, GSAP and so on); the picture does change continuously, but it does not reach the browser animation API, so scale start, duration limits and "reduce motion" cannot be checked automatically | Open the enter/exit frame sheets and confirm each item; no need to rewrite as CSS transitions just to pass the check |
| `overlay-exit-slower` | ! | The audit found overlays exiting slower than they enter | Exit duration 60–70% of enter, with the `--ease-exit` accelerating curve |
| `overlay-slow` | ! | The audit found overlays entering too slowly (dialogs/drawers over 500ms, menus/bubbles over 300ms) | Dialogs and drawers within 250–400ms (`glide`), menus and bubbles within 180–250ms (`out`) |
| `overlay-not-anchored` | ! | The audit found non-modal menus or bubbles more than 48px from the trigger button, so you cannot tell what opened them | Anchor the menu next to the trigger (4–8px gap), with `transform-origin` pointing at the trigger |
| `overlay-esc` | ! | The audit found overlays that do not close on `Escape` | Listen for `Escape` on `keydown` (or use native `<dialog>` / `popover`) to close the current overlay |
| `overlay-focus` | ! | The audit found focus not returning to the opening button after a modal closes | Record the trigger before opening, call `trigger.focus()` after closing |
| `overlay-scroll-lock` | ! | The audit found the scrollable background page still scrolling while a modal is open | Set `document.body.style.overflow = "hidden"` while open (or use `dialog.showModal()`), restore after closing |
| `tabs-no-motion` | ! | The audit found tabs switching with no transition, the selection indicator just jumping | Transition `translate` and `width` on a separate slider (`snap`), or give the panel a short transition |
| `accordion-no-motion` | ! | The audit found accordions jumping in height when expanding | Transition height and opacity with `grid-template-rows: 0fr → 1fr` or Web Animations (`glide`) |
| `plan-missing` | ✗ | A `--plan` action produced no browser animation | Check that the selector hits the target and the motion is bound, or implement it with `motion-kit.js` / CSS transitions |
| `plan-reduced` | ✗ | With "reduce motion" on, `--plan` actions still translate or scale | Strip translate and scale under reduced motion, keep only opacity changes |
| `plan-too-slow` | ! | A `--plan` motion exceeds the duration limit of its chosen feel | Tighten the duration to the feel or reduce stagger delays |
| `too-many-highlights` | ! | The `--plan` marks more than 2 items `highlight: true` | Keep at most 1–2 highlight moments per page, return the rest to regular feels |
| `film-static` | ! | The picture did not change during a `--timeline` or `--scroll-film` recording (fewer than 2 distinct frames) | Confirm autoplay has started, the target is in the viewport, or scroll progress is bound to that container |
| `too-many-entrances` | ! | More than 12 elements enter separately on the first screen | Let only the hero and the first layer of content enter |
| `idle-loops` | ! | 2+ endlessly looping animations on the first screen | At most one, and it expresses state |
| `transition-all` | ! | `transition: all` is used | List only the properties that change |
| `default-ease` | ! | Translate or scale uses the default `ease` or `linear` | Use the feel variables |
| `big-hover` | ! | Hover moves more than 6px or scales beyond 1.05 | Lift 2–4px, scale at most 1.03 |
| `long-transition` | ! | Styles contain transitions over 600ms | Take values from the duration table in [feel.md](feel.md) |
| `slow-feedback` | ! | Animation triggered by an action exceeds 600ms | Same as above |
| `no-press-feedback` | ! | Nothing changes at the moment of press on click | Add an `:active` scale or bind press feedback with `press(el)` |
| `audit-skipped` | ! | Some components could not be operated during the audit, most likely because earlier actions changed the page (navigation, re-render, removed elements) | Run `--action click:<selector>` on them separately, or re-audit in the state where they live |
| `not-interruptible` | ! | Keyframe animation replays from the start on rapid clicks | Use transitions or `motion-kit.js` for state switches |
| `layout-props` | ! | Large elements animate width/height or position properties | Use transform and opacity |
| `long-frames` | ! | Long frames over 50ms appear | Fewer simultaneous animations, avoid interleaved layout reads and writes |
| `reduced-motion-missing` | ! | The reduced-motion check was skipped and the styles have no matching rule either | Add the rules |
| `console-errors` | ! | Console errors | Fix the errors first |

## Reading the frame sheets

Each sheet holds at most 12 frames of one action (`--timeline` at most 16); times are ms at normal speed. Check item by item:

- **Origin**: does the thing come out of what triggered it? Does it pop out of the screen center, a corner or 0 size?
- **Order**: does the hero move first? Does what it drags along come a bit later and smaller?
- **Direction**: within one switch, does everything head the same way?
- **Middle frames**: any ghosting of old and new pictures overlapping, squeezed text, layout jumps?
- **Ending**: are the last few frames still and cleanly settled? Still wobbling means too much overshoot or too long a duration.
- **Rhythm**: most of the change should finish in the first half; if the first frames barely move, the curve warms up too slowly.

## Limits

- Records only browser-managed animations: CSS transitions, CSS animations, Web Animations, and motion libraries built on them. Animations that change styles from script each frame (hand-written `requestAnimationFrame`, some GSAP usage), Canvas and WebGL show only in the frame sheets, not in the stats. The exception is overlays in the audit: without browser animations the script compares an overlay's opacity, position, size and clip frame by frame, and 3+ consecutive changes record `overlay-script-driven` instead of `overlay-no-enter` / `overlay-no-exit`. `plan-missing` in `--plan` still looks only at browser animations: a plan item truly driven by script each frame with no CSS transition is reported missing; confirm against the frame sheets and state it in the delivery notes.
- Animations that change styles from script each frame are not slowed and play at real speed; the ms labels on the frame sheets are converted by the slow-down factor and read too small for them; look at the frame order, not the time labels.
- While capturing frames, page animations are slowed but `setTimeout` is not; multi-segment animations chained with timers switch early in the frame sheets. Chain multi-segment animations with `transitionend` or `animationend` instead; the rhythm is also more reliable in real use.
- Cross-origin stylesheets cannot be read, so the static scan misses their rules.
- Hover checks run in a desktop viewport; touch devices have no hover, so entries that appear only on hover need another way in.
- Frame rate is measured only in a headless browser; real-device performance is what counts; never claim "smooth 60 fps" without measuring.
