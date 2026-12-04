# Motion

## Contents

- [Build three motion points on every interface first](#build-three-motion-points-on-every-interface-first)
- [Feel](#feel)
- [Echo: connect actions to each other](#echo-connect-actions-to-each-other)
- [Interface transitions](#interface-transitions)
- [Duration and amplitude](#duration-and-amplitude)
- [Say the invisible result](#say-the-invisible-result)
- [Experience and performance](#experience-and-performance)
- [Checking motion](#checking-motion)
- [Web implementation hints](#web-implementation-hints)

## Build three motion points on every interface first

An interface with no motion at all is like a screenshot: a press gets no response, a switch has no origin, and the user can only guess what just happened. For a new interface, or one whose interaction flow changed, build these three first:

1. **Feedback on the primary action.** Respond the instant it is pressed and hand over a result on completion: the button sinks and springs back, a checkmark draws itself, a number rolls to its new value.
2. **The origin of one state switch.** On select, expand, view change, or list item add/remove, let people see where things come from and where they go. See "Interface transitions" below.
3. **One entrance on first arrival.** The protagonist arrives first, the rest follow in reading order; play only on first entry.

Every motion added beyond these three must carry one of: feedback, guidance, continuity, or brand expression. Scroll fade-ins, parallax, mouse-following, and decorative loops are the most likely to become distractions.

| Purpose | Ways to consider |
| --- | --- |
| Press, focus, expand, or ordinary state change | The browser's native transitions, or the small transitions an existing component already ships with |
| Switching between views, elements changing position | Shared-element transition; see "Interface transitions" below |
| Drag, gestures, changes of position and size, animation coordinating several elements | The mature motion library already in the project |
| Special brand visuals, materials, complex physics | Images, 3D, shaders, or pre-rendered video, chosen by need; for when to use real-time 3D see [media](media.md) |
| Controlling the progress of a narrative with mouse, touch, or scroll | Make the animation's progress follow the input directly, and handle scrolling back and fast input well; see [scroll narrative](scroll-narrative.md) |

For interfaces that need precise control of state, write the animation in code; where how the picture changes is already fixed, generated video is fine. Controls that show live data or that people actually operate must not be replaced by video.

## Feel

The feel of motion is derived from the direction's material and tone; name and pick parameters (spring stiffness / damping) by "action + physical object":

| Action | Physical reference | Stiffness / damping | Fits |
| --- | --- | --- | --- |
| Click | Magnet snapping on, latch, toggle switch | 350–400 / 10–15 | Buttons, switches, dropdown expansion |
| Slide-in | Pneumatic door closer, damped drawer | 250–300 / 20–25 | Bottom panels, drawers, collapse |
| Flow | Pouring honey, mist spreading | 150–200 / 30–40 | Page transitions, main visual appearing |
| Slam | Hammer blow, heavy object dropped on a table | 400–500 / 5–10 | Confirming a choice, completion feedback |
| Rebound | Rubber ball, trampoline | 300 / 8 | Celebration prompts, kids and games |
| Float | Helium balloon, drifting fluff | 100 / 25 | Meditation, dreamy scenes, idle loops |

Heavy materials (stone, metal, ceramic) lean toward click and slam; light materials (paper, cloth, mist) lean toward float and flow. Use short, sharp motion for high-frequency actions; reserve long, lingering motion for rare brand moments. Loud, rough directions may use hard cuts, 80–150ms linear jumps, and dropped frames as deliberate brand expression; what is banned is only the unconsidered default easing.

Overshoot scales with area. Large things such as whole pages and panels overshoot no more than 1–2%, otherwise the whole picture wobbles; small things such as badges and checkmarks may overshoot 10–20% to look springy. The low-damping values in the table are for small objects only.

On the web a spring can be written as an easing curve: numerically integrate the displacement from the stiffness and damping, take 20–30 sample points into `linear()`, and set the duration to the moment the displacement stays within 0.5% of the endpoint. Unsupported browsers fall back to a similar `cubic-bezier`.

## Echo: connect actions to each other

The change caused by one action passes down the same path, and the end of one segment is the start of the next; do not let the button, panel, and number each move on their own.

- **Start from where the action happened.** Click "Add to bag": the product shrinks to a dot and flies into the bag, and the number on the bag bumps. Delete a row: it retreats toward the delete button and the rows below fill in.
- **One switch, one direction.** A card slides left, and the title, index, and background color also change leftward; a number rolls up, and the progress also rises. Once directions are mixed, it becomes several unrelated animations.
- **The protagonist moves first, the rest are pulled along.** Affected things follow 40–80ms later with smaller amplitude, as if pulled by the protagonist. If everything starts at once with the same amplitude, it just looks like a flash.
- **Shape relay.** An element in the previous state becomes an element in the next state: a button expands into a panel, a search icon stretches into an input, a play button turns into a pause button. The user sees at a glance that it is the same thing.
- **Motion and visuals are the same material.** The weight, pauses and rebound of motion follow from the chosen direction; with a direction card, look at its generation engine and control grammar.

### Find the clever touch in the product

A clever touch makes one motion tell the product's own story; it is not adding more tricks. State it in one sentence: which thing in this product, because of which user action, undergoes a change only it would have.

If no such action can be found, get the three basic motions right and do not force one. At most one or two clever touches per page; keep the rest of the motion quiet and short.

## Interface transitions

**Continuity.** What the user tapped is the protagonist of the next screen. Going from a list into detail, the tapped item enlarges into the detail and the other items fade out; on return it shrinks back to its place and the page returns to its previous scroll position. If the original position is no longer in the viewport, scroll it into view first, then shrink back.

**Consistent direction.** The next item enters from the right, the previous from the left; opening and closing are inverse processes; a side panel slides in and out from the side it sits on. Animation with arbitrary direction confuses more than no animation.

**No cross-fade when only the shape changes.** Switching viewport, filtering, expanding a description, zooming: in these changes the content is still the same thing, only its size and position changed. Let the outer frame morph directly and show the new state of the content immediately. A cross-fade overlays the old and new pictures at different scales and produces ghosting. Fade in and out only when the content itself is replaced.

**Handle leaving, joining, and staying separately.** Removed items fade out, newly added items fade in, remaining items slide to their new position. If all three use the same fade, the list flickers as a whole.

**The selection indicator is a sliding block.** Segmented controls, tabs, and the current item of a list all use the same backing plate sliding to the new position, rather than the old one switching off and the new one lighting up. When options differ in width, the width transitions too. On first display, window resize, and after fonts finish loading, place it directly; do not grow it from zero width.

**Prepare the destination first.** Content the destination has to load, such as images or embedded pages, is loaded or pre-rendered first, otherwise the animation stalls on a white screen. Views that are switched back and forth are pre-rendered and kept in the page, so switching only moves them without reloading. Fade in after content finishes loading, without flashing a white background first.

**Leaving is faster than entering.** Exit duration is about 60–70% of entry, with an accelerating curve; entry uses a decelerating curve or a spring.

**Give feedback at the end.** When already at the first or last item, nudge gently (10–15px there and back) rather than doing nothing.

### Stability trade-offs of full-page transitions

Full-page switches differ from component transitions: the old page unmounts and the new page mounts. By how stable and how hard they are, there are three kinds:

- **Curtain / Wipe.** A solid color, texture, or geometric shape sweeps across or covers the whole screen, and while it blocks the view the old page is unmounted and the new one mounted. It is the simplest and most stable; the two pages' structures are unrelated, and it suits the vast majority of pages.
- **Overlapping.** Old and new pages are on screen at the same time, staggering, pushing each other, or fading in and out in layers. It looks coherent, but both pages' DOM must exist at once, and layering and memory must be managed.
- **Shared Element.** A key element morphs from the old page all the way into the new page, e.g. a thumbnail enlarging into the detail page's main image. It looks smoothest and is also the most error-prone: the user double-clicking fast, interrupting midway, going back, or a changed viewport all easily cause misalignment and flicker, so a fallback must be kept: when something goes wrong, show the settled state directly.

A splash screen on first visit can show a short narrative or progress while large files load; for in-site page navigation, use the full-page values in "Duration and amplitude" below, so the transition does not block the user from seeing content.

## Duration and amplitude

| Subject | Duration | Key points |
| --- | --- | --- |
| Press, switch, selection indicator | 150–300ms | Scale to 0.96–0.98 on press, take effect immediately on press (about 80ms), spring back on release |
| Dropdown, popover, tooltip | 180–250ms | Expand from the direction of the trigger; scale starts around 0.96, not from 0 |
| Panel, drawer, sidebar | 250–400ms | Pick by travel distance; the farther, the longer |
| Full-page or view switch | 350–500ms | Beyond 500ms people feel they are waiting |
| Sequential appearance on first entry | 40–80ms between items | Total no more than 600ms; play only on first entry, do not replay on re-render or state restore |

This table governs interface operations. For the performance durations of games and lotteries, see [play](play.md).

Hover lift is 2–4px, with the shadow deepening accordingly. A hover effect with displacement over 20px looks frivolous.

## Say the invisible result

When a click produces an invisible side effect, such as copying to the clipboard, saving in the background, or sending, use a brief notice that states the result itself, e.g. "Copied: ...", rather than just "Success". Confirmation moments, such as selecting or completing, may use one small pop, played only the first time the state changes and not replayed on repeated clicks.

## Experience and performance

Reuse the motion rhythm and component capabilities already in the project. For frequently performed actions, give feedback immediately and do not let animation slow the task itself.

Animations must be interruptible. On continuous fast actions, the new animation continues from the current position and does not jump back to the start to replay. A CSS transition restarts from the current value, suited to high-frequency switching; a keyframe animation replays from the start, suited to one-time entrances. Business state updates immediately and does not wait for the animation to end.

For continuously playing animation on the web, prefer animating only transform and opacity, and list in the transition only the properties that change; very small indicator blocks may transition width and height directly. Code that runs every frame needs conditions to stop and clean up, and must not alternate between reading layout and writing layout; stop when scrolled offscreen or when there is nothing to do. The page usually cannot be clicked during a full-page transition, so keep full-page transitions short.

Wherever there is notable displacement, scaling, or scroll effects, accommodate users with "reduce motion" enabled: all states land directly in place, with no content missing. Essential information and primary actions must not wait for autoplay, sound, or animation to finish before appearing.

## Checking motion

Operate it once at normal speed, then once backward, and press fast several times: no ghosting or jumping, elements do not appear abruptly, do not fly in from odd positions, and do not get stuck in an intermediate state. With "reduce motion" on, the content is directly readable. Report frame rate or performance improvements only after actually measuring.

## Web implementation hints

- The browser's native view transitions suit "the same object changing from one place to another": give the elements in the before and after states that represent the same object the same transition name; names must be unique at any one moment.
- In shape-only transitions, hide the old snapshot and show the new state directly, and there will be no ghosting.
- Only a few pseudo-classes may follow a transition pseudo-element, such as `:only-child`; writing `:not(...)` invalidates the whole rule. When rules must differ by scenario, add an attribute on the root element to switch.
- Embedded pages and images are cut into snapshots during a transition; starting the transition before the destination has loaded ends in blank.
- For nodes already positioned by the SVG `transform` attribute (such as `<g transform="translate(...)">`), do not stack CSS `transform` keyframe animation directly on them, or it overrides the original coordinates; wrap them in an outer `<g>`, use the separate CSS `translate`/`scale` properties, or transition only opacity.
