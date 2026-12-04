# Feel, duration and choreography

Main entry: [SKILL.md](../SKILL.md). Read when setting feel, choosing durations, or arranging how several elements work together.

## Contents

- [Four feels](#four-feels)
- [Derive feel from product material](#derive-feel-from-product-material)
- [Duration and amplitude](#duration-and-amplitude)
- [Where a premium feel comes from](#where-a-premium-feel-comes-from)
- [Echo: connect actions to each other](#echo-connect-actions-to-each-other)
- [Enter and exit](#enter-and-exit)
- [Clever touches](#clever-touches)

## Four feels

Every interface motion picks only from these four feels; values come from `spring.mjs --tokens`, never hand-written curves:

| Feel | Sensation | Used for | Approx. duration | Overshoot |
| --- | --- | --- | --- | --- |
| `snap` | A clip snapping shut, crisp | Toggles, selection sliders, checks, small controls changing place | 230ms | Almost none |
| `glide` | A damped drawer, smooth and settled | Panels, drawers, expand/collapse | 500ms, most of it in the first 250ms | None |
| `flow` | Flowing slowly across | View switches, large movements, first-screen hero | 600ms | None |
| `pop` | A light bounce | Only small things such as badges, likes, success marks | 350ms | About 5% |

A spring curve is steep at the front with a long tail, so it looks faster than an ease of the same duration. That is why `glide` is labeled 500ms but the eye feels only about 250ms.

Where springs are not used: press shrinks into place with `--ease-out` in 80–120ms; exit uses `--ease-exit`; color and shadow changes use `--ease-out` 150–200ms.

Overshoot follows area. Large things like whole pages and panels never overshoot, or the whole picture wobbles; only small things use `pop`. `spring.mjs --stiffness N --damping N` converts spring parameters into the real overshoot and duration; the common "stiffness 380, damping 12" actually overshoots about 36% and wobbles for nearly 0.9 s; do not use it in interfaces.

## Derive feel from product material

- Heavy materials (stone, metal, ceramic) and tool products: mainly `snap`, short motions, almost no overshoot.
- Light materials (paper, cloth, mist) and content and reading products: mainly `glide` and `flow`, short travel, carried by opacity transitions.
- Kids, games and celebration moments: small things may use `pop`; large areas still never wobble.
- Loud, rough brands may use hard cuts, 80–150ms linear jumps and dropped frames as deliberate expression; what is not allowed is only the unconsidered default `ease`.

A product picks one main feel, with at most one supporting feel.

## Duration and amplitude

| Object | Duration | Key points |
| --- | --- | --- |
| Press, toggle, selection indicator | 150–300ms | Press shrinks to 0.96–0.98, takes effect on press, springs back on release |
| Dropdown, bubble, tooltip | 180–250ms | Expand from the trigger's direction, scale starting at 0.95–0.97 |
| Panel, drawer, sidebar | 250–400ms | Scale with travel distance; the farther, the longer |
| Whole page or view switch | 350–500ms | Beyond 500ms people are waiting |
| Staggered appearance on first entry | 40–80ms between items | Total at most 800ms; not replayed on re-render or state restore |

Movement amplitude: entrance travel 8–16px, hover lift 2–4px, end-of-range bounce 10–15px. Hover movement beyond 20px looks flimsy.

## Where a premium feel comes from

The difference between cheap and premium is mostly a few numbers:

| Cheap | Premium |
| --- | --- |
| Flies in from 40px away | Slides into place from 8–12px |
| Grows from `scale(0)` | Scales from 0.96 to 1 while fading in |
| Every element moves | Only the hero moves, the rest stays quiet |
| Everything starts together with the same amplitude | The hero arrives first; what it drags along comes a bit later and smaller |
| You can operate only after the animation ends | State updates at once; the animation can be interrupted any time |
| Decoration that loops forever | A screen that comes to rest |
| Enter and exit equally slow | Exit is faster |

Entrances may pair the movement with a 2–4px blur that disappears with it, which looks softer; not on large elements, since blur is expensive.

Text enters by line or by block, not by character. Per-character animation is only for a few characters such as a brand headline, and must not hurt screen readers or copying.

## Echo: connect actions to each other

Changes caused by one action pass along one path; the end of one segment is the start of the next; buttons, panels and numbers never move each on their own.

- **Start from where the user operated.** Click "Add to bag": the product shrinks to a dot and flies into the bag, and the bag's number jumps once; delete a row: it collapses toward the delete button and the rows below move up.
- **One switch, one direction.** When a card slides left, its title, index and background also change leftward; when a number rolls up, progress rises too.
- **The hero moves first, the rest is dragged along.** Affected things follow 40–80ms later with smaller amplitude. When everything starts together with the same amplitude, it just looks like a flash.
- **Shape relay.** A button expands into a panel, a search icon stretches into an input, play turns into pause, so users see at a glance they are the same thing. Rules and samples for continuous morphs across states inside one component are in ["One take inside a component" in patterns-one-take.md](patterns-one-take.md#one-take-inside-a-component).

## Enter and exit

- Exit is about 60–70% of enter duration; enter uses a spring or decelerating curve, exit an accelerating curve.
- Opening and closing are inverse processes; a side panel enters and leaves on its own side.
- Removed items fade out, new ones fade in, remaining ones slide to their new place; with the same fade for all three, the whole list flickers.
- At the end of a range, give a light bump (10–15px there and back) rather than no response.

## Clever touches

A clever touch makes one motion tell this product's own story; it is not more tricks. First write it as one sentence: which thing in this product, because of which user action, changes in a way only it would.

If you cannot write that sentence, get the three basic motions right and do not force one. At most one or two clever touches per page; the rest of the motion stays quiet and short. Continuity across states, mapping input to parameter space, step-by-step gestures and runtime lifecycle are in [principles.md](principles.md).
