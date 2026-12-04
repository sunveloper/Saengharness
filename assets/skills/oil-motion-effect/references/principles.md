# Interface motion choreography, input mapping and runtime notes

Main entry: [SKILL.md](../SKILL.md). Source: general principles for coded interface motion distilled from the same design spec's "Motion", "Scroll narrative" and "Play: skeleton, visuals and acceptance", and the interaction animation spec's "Creative methods for interaction animation", "Web motion reference patterns" and "Runtime control" (generated video and frame-sequence pipelines are out of this file's scope).

## Contents

- [Three action layers and three-state acceptance](#three-action-layers-and-three-state-acceptance)
- [Transition continuity and whole-page transition trade-offs](#transition-continuity-and-whole-page-transition-trade-offs)
- [Map input to parameter space](#map-input-to-parameter-space)
- [Three time controllers and stepped gestures (one step per gesture)](#three-time-controllers-and-stepped-gestures-one-step-per-gesture)
- [Scroll narrative and material-based entrances](#scroll-narrative-and-material-based-entrances)
- [Floor rules for translating spatial choreography patterns](#floor-rules-for-translating-spatial-choreography-patterns)
- [Feedback loops for gamified and playful interactions](#feedback-loops-for-gamified-and-playful-interactions)
- [Input, layout and frame lifecycle discipline](#input-layout-and-frame-lifecycle-discipline)

## Three action layers and three-state acceptance

Before building, tell which layer a change happens in; never mix state management with container geometry:

| Layer | Question it answers | Interface motion approach |
| --- | --- | --- |
| **Container choreography** | Which window takes focus, how a panel enlarges, when images and text give way? | Control geometry with `transform`, `clip-path`, corner radius, mask opacity and stacking |
| **UI state** | What is selected now, which step the operation is in, can the user cancel or go back at any time? | Code maintains real data, text, focus and keyboard events at once; animation only expresses state, never blocks or replaces it |
| **Invisible results** | Did an operation with no positional change, such as copy, background save or send, succeed? | Say the result itself in a short notice (e.g. "Copied: ..." rather than just "Success"); confirmation micro-pops play only on the first state change, never replayed on repeated clicks |

**Three states and reversibility**: check any interaction motion by comparing at least "static start, mid-change frame, static end"; for continuous input (scroll, drag, pointer follow) also test **stopping midway** (the picture holds at any moment, with no motion blur hiding flaws) and **reversing** (scrolling back, releasing to cancel, rapid clicks back all turn back smoothly from the current position).

## Transition continuity and whole-page transition trade-offs

### No cross-fade when only the shape changes

When switching viewports, filtering, expanding a description or scaling a container, the content inside is still the same thing; only size and position changed:

- Let the frame morph directly (FLIP or width/height/clip transitions), with content showing the new state at once.
- Never cross-fade two snapshots of the same object at different scales, or the middle frames show double images.
- When using native View Transitions for pure size/position morphs, hide the old snapshot (`::view-transition-old(name) { display: none; }`) and show the new view directly; note that `::view-transition-*` pseudo-elements accept only a few pseudo-classes such as `:only-child`; writing `:not(...)` invalidates the whole rule, so switch per scene with a `data-*` attribute on the root element.
- For nodes already positioned by the SVG `transform` attribute (such as `<g transform="translate(...)">`), do not stack CSS `transform` keyframes on them, or the original coordinates get wiped; wrap them in an outer `<g>`, use the separate CSS `translate` / `scale` properties, or transition only opacity.

### Prepare the destination first

- Images or subviews the destination shows finish loading or decoding (`img.decode()`) before the transition starts; never end the animation on a white screen.
- Views switched back and forth frequently (e.g. workbench tabs, board and list views) are pre-rendered and kept in the DOM; switching changes only visibility and offset, never unmounting and remounting repeatedly.

### Three stability trade-offs for whole-page transitions

A whole-page switch unmounts the old page and mounts the new one; choose among three levels by stability and implementation cost (cards in [patterns-page.md](patterns-page.md)):

| Approach | How | When to use and fallback |
| --- | --- | --- |
| **Curtain / wipe** | A solid or geometric curtain sweeps across the screen; the instant it covers everything, unmount the old page and mount the new one, then it withdraws to the other side | Most stable and simplest; first choice when the two pages' DOM structures are unrelated; not for high-frequency back-office switching |
| **Overlapping** | Old and new pages are present at once, pushing in the same direction or fading in and out with layered offsets | Good continuity, but two DOM trees exist at once; stacking must be locked and the old nodes cleaned up promptly after `transitionend` |
| **Shared element** | The key hero (e.g. a list thumbnail) morphs all the way into the new page's main image while other elements give way | Most natural and most fragile: rapid double clicks, going back midway, window resize or the source scrolling out of view easily misalign it; keep a fallback (scroll the source back into view first, or degrade to an in-place fade) |

## Map input to parameter space

Do not default every request to "fade in on scroll" or "scale up on hover". First look at the structure of the continuous parameters the input source produces:

| Input source | Continuous parameter | Parameter structure | Interface changes it suits |
| --- | --- | --- | --- |
| `scroll` | Whole-page or section progress, scroll speed | `linear` (one-dimensional `0→1`) | Sticky-stage one take, small window expanding into the main stage, 3D perspective display straightening, chapter indicators and horizontal gallery progress |
| `pointer` | Angle from center, or `x / y` 2D offset and distance | `circular` / `2d` | Magnetic buttons, local card highlights, 2D micro-tilt parallax (near the center almost head-on, tilting clearly only away from it; never fake 2D distance with 1D circular progress) |
| `drag` | Displacement vector, stretch distance, release velocity | `linear` / `2d` | Multi-stop bottom sheet snapping, swipe-left row actions, before/after split lines, card stack flings and free canvas panning |
| `touch / orientation` | Gyroscope tilt, pinch distance and center | `2d` | Card sheen and foreground layer offset (permission must be requested by a user gesture; on refusal or desktop fall back to pointer/static) |
| `audio / data / state` | Live volume envelope, business values, discrete state enums | `linear` / `discrete` | Voice listening/thinking orbs, progress rings, numbers rolling from old to new value (volume reflects only input activity, never fakes background task progress; no fake random jitter without input) |

## Three time controllers and stepped gestures (one step per gesture)

### Three time controllers

The same scroll or gesture input can sit behind three kinds of time control; never mix them:

1. **Continuous scrub (`scrub`)**: the picture stops wherever the input stops (`progress = clamp((value - start) / (end - start), 0, 1)`). Suits one takes, window expansion, parallax layers. Use `scrub()` from `assets/motion-kit.js` with a `0.16` damping factor to absorb the steps of mechanical wheels.
2. **Segment play (`segment-play`)**: input only picks the next discrete state; the transition then plays out at its own feel duration. When the user reverses midway, cancel the current animation at once and retreat from the current computed style toward the previous state; never queue up old animations.
3. **Autonomous (`autonomous`)**: idle breathing, loading states or seamless marquees. Loop only when expressing live state or when the seam closes perfectly; pause at once when off screen.

### Stepped gesture strategy (One-Gesture-One-Step)

When switching discrete chapters, full-screen slides or carousel cards with the wheel, trackpad or swipe gestures, keep four anti-runaway rules:

- **One step per gesture (merge inertia sequences)**: one light trackpad swipe throws dozens of `wheel` events in a row. After the first switch, enter a cooldown lock and unlock only once wheel intervals widen or velocity decays, merging one inertia sequence into one directional intent; never jump three or four screens on raw events.
- **Retarget midway (`retarget`)**: when the user flicks the opposite way before the transition finishes, interrupt directly and head from the current position to the new target; never queue behind the previous segment.
- **Boundary feedback (`clamp`)**: pushing forward on the first item or backward on the last, limit the overshoot and give a short `10–15px` bump; never stay silent.
- **Programmatic navigation lock (`programmatic_navigation = ignore`)**: while the user clicks a table-of-contents anchor or code calls `scrollTo` for smooth positioning, temporarily ignore chapter triggers from the scroll listener, so the page's own smooth scroll does not trigger a state-switch loop.

## Scroll narrative and material-based entrances

Landing pages, brand pages and product launch pages follow these limits when choreographing scroll (docs, back offices, forms and readers do no scroll narrative and no global smooth scrolling):

### First-screen depth and the wordmark tucking into the nav

Do not lock every first screen into the same zoom by default; choose one of two by first-screen structure, or put the narrative mid-page (cards in [patterns-scroll-story.md](patterns-scroll-story.md)):

- **First-screen depth** (for first screens with clear foreground/background layers): pin `100–200vh` (`80–120vh` on phones), at least two layers changing at different speeds, the main layer scaling at least `15%` or moving at least `15vh` (too small and the pin has no point); a large headline may act as a graphic layer in the zoom, while body text, buttons and forms stay `1:1` readable and clickable; it must hand over naturally to the next section at the end.
- **Wordmark tucks into the nav** (for first screens that are a full-bleed brand wordmark): over `60–100vh` of scroll, the wordmark filling the content width shrinks with `transform` (never animating `font-size`) along a path to the exact position and size of the top-bar logo, and the top bar shows no second duplicate logo; as the wordmark leaves the first screen the next section's content is already in view. With reduced motion the wordmark stays on the first screen and the top bar shows the logo directly.

### Three seams for a one take

For multi-scene continuous scroll or cross-state morphs, first decide "where the seam hides" (details in [patterns-one-take.md](patterns-one-take.md)):

1. **Scale penetration**: zoom one level in or out on an anchor object at the center, bringing out the next layer of detail.
2. **Occlusion transition**: in the frame where a foreground panel, card or curtain briefly fills the stage, switch to the next scene's layout underneath.
3. **Shape match**: the two scenes' subjects keep the same screen rect and corner outline (or interpolate across with `morphClip` / `flip`), replacing only the inner structure.

**Pause before speaking, leave a skip exit**: every scene leaves a scroll range where the picture is still, and text meant to be read appears only in still ranges; put a skip anchor before long scroll passages; with "reduce motion" on, release the pin and break it into ordered still blocks.

### Choose section entrances by content and material

For the one or two core sections that really need scroll-triggered entrances, derive the entrance from content and material; never apply the same "move down 40px and fade in" to the whole page:

| Section content | Matching entrance |
| --- | --- |
| Cards, price tags, physical modules | Settle with weight (`glide`); each card is pulled out by the previous one `40–60ms` later |
| Steppers, timelines, flows | Draw the connecting line along reading direction first, then nodes land one by one |
| Numbers, key metrics | Roll from the old value (or a non-zero baseline) to the target with cubic deceleration (`countTo`); high digits settle first, last digit last |
| Lines, line charts, paths | Draw `stroke-dashoffset` along the data flow, with a slight enlarge when the end lands |
| Images, photo frames | Outer mask `clip-path` reveals, while the image shrinks back from `1.06–1.08` to `1` |
| Big headlines, manifestos | Rise word by word or line by line from a line-height mask, or light up word by word from dark with scroll |

## Floor rules for translating spatial choreography patterns

When bringing spatial interactions from external motion sites into real products, keep six usability floors:

1. **Small window expanding into the main stage**: let users recognize the object and title in the window first, then expand the media window to full bleed with `clip-path` or width/height interpolation while the surrounding text gives way; scrolling back shrinks it into the original window.
2. **Many images converging and scatter into order**: when several cards converge from scattered or a 2×2 grid into one focus, keep each DOM node's identity stable the whole way, never swapping images midway; if there is an automatic gather on entry, state clearly when control returns to scrolling; on phones show fewer images at once or lay them out as an ordered list.
3. **Perspective display straightening**: when software screenshots or a workbench enter in 3D perspective (e.g. `perspective(1200px) rotateX(18deg)`), scrolling on must straighten them fully to a readable head-on `rotateX(0deg)` view and hold for enough scroll distance; text and clickable controls must never stay slanted; on touch reduce the tilt or go head-on so taps land accurately.
4. **Compress neighbors, expand the current choice**: a horizontal accordion gallery switches its discrete active item by click, touch or keyboard focus; auto-rotation must never switch away a card the user is reading; compressed neighbors still keep a recognizable title or number; on phones switch to vertical expansion or a standard list.
5. **In-place hover previews and relation nodes**: when a text link floats a preview image on hover, the overlay sets `pointer-events: none` and avoids viewport edges, never covering the link's own click; keyboard `focus-visible` triggers the preview too. When a node in a ring or star-map relation view is selected, automatic orbiting must pause so the detail card does not run away while being read.
6. **Accumulated usage traces**: when mapping real operation counts or milestones to badge sheen, stamps or component appearance stages, the mapping must be deterministic and reproducible, and no stage may lower text contrast or look like a broken or disabled button.

## Feedback loops for gamified and playful interactions

Playful interfaces such as lucky draws, check-ins, idle growth and interactive gadgets (cards in [patterns-game.md](patterns-game.md) and [patterns-delight.md](patterns-delight.md)) keep four rules:

- **Ordinary results happen in place**: everyday points and ordinary output finish right in the scene with floating text, flying into slots and number jumps, never a modal settlement dialog interrupting the next operation; only rare achievements, first unlocks or big prizes stop for a dedicated show.
- **Spread feedback intensity into tiers**: rare and ordinary results differ clearly in duration, bounce (`pop`) and light effects; quiet tools and focus products do only one clean settle, never forcing in confetti and vibration.
- **Where force comes from reads even in sequence images**: in frames of inserting a coin, grabbing, stamping or checking in, the point of force, the pushed subject and the landing cushion are clear; never replace action relations with flashy textures.
- **Exhausted state and refresh consistency**: when counts or balance reach zero, stop idle wobble and click-inviting glows at once; if the user refreshes, backgrounds the tab or goes back mid-show, the business result and deduction state must already be persisted consistently.

## Input, layout and frame lifecycle discipline

- **Separate reads and writes, at most one DOM write per frame**: `scroll`, `pointermove` and `touchmove` callbacks only update target values; styles are updated together in a `requestAnimationFrame` loop, which stops as soon as the current value catches the target (difference `< 0.0005`); never spin rAF while idle.
- **Never cache measured rects forever**: window resize, font loading and accordion toggles all change element coordinates. Re-measure slot rects with `ResizeObserver` (e.g. `measure()`); never measure `getBoundingClientRect()` once at module load and use it forever.
- **Stop off screen and in the background**: pause marquees, canvas ripples and continuous interpolation with `IntersectionObserver` when a component scrolls out of view; listen to `document.visibilitychange` to pause timers and animations when the tab is backgrounded, and continue smoothly from the latest state when it returns.
