# Runtime `motion-kit.js`

Main entry: [SKILL.md](../SKILL.md). Copy `assets/motion-kit.js` into the project and `import` it; in React, Vue or Svelte call it after mount (e.g. `useEffect`, `onMounted`).

`motion-kit.js` is built on the native browser Web Animations API, zero dependencies, framework-agnostic, and handles three things uniformly:

1. **Reduced motion**: when the system has `prefers-reduced-motion: reduce` on, translate and scale are stripped automatically, keeping only the opacity transition or rendering the still keyframe directly.
2. **Interruptible any time**: when a new animation starts on the same element, the computed style at that moment becomes the new start and the old animation is cancelled; it never jumps back to the start and never leaves finished old animations stacked.
3. **Promise relay**: the Promise returned by animation functions resolves both when the animation ends normally and when it is interrupted midway, so you can `await` it directly.

```js
import {
  feel, spring, play, press, enter, exit, stagger,
  measure, flip, morphClip, countTo, scrub, drag, rubber, segment, ease, lerp, lerpRect, reduced,
} from "./motion-kit.js";
```

## Contents

- [`feel`](#feel)
- [`spring`](#spring)
- [`reduced`](#reduced)
- [`play`](#play)
- [`press`](#press)
- [`enter`](#enter)
- [`exit`](#exit)
- [`stagger`](#stagger)
- [`measure`](#measure)
- [`flip`](#flip)
- [`morphClip`](#morphclip)
- [`countTo`](#countto)
- [`scrub`](#scrub)
- [`drag`](#drag)
- [`rubber`](#rubber)
- [`segment`](#segment)
- [`ease`](#ease)
- [`lerp`](#lerp)
- [`lerpRect`](#lerprect)

## `feel`

- **Purpose**: the built-in feel preset table, values identical to `scripts/spring.mjs --tokens`, with four spring feels and two common bezier curves.
- **Parameters (keys)**:
  - `feel.snap`: `spring(0.28, 0.12)`, for toggles, sliders, checks, small controls changing place (about `229ms`).
  - `feel.glide`: `spring(0.42, 0)`, for panels, drawers, expand/collapse (about `497ms`, no overshoot).
  - `feel.flow`: `spring(0.5, 0)`, for view switches, large movements, first-screen hero (about `592ms`, no overshoot).
  - `feel.pop`: `spring(0.32, 0.32)`, only for small things such as badges, likes, success marks (about `351ms`, about 5% overshoot).
  - `feel.out`: `{ easing: "cubic-bezier(0.23, 1, 0.32, 1)", duration: 200 }`, for press and short deceleration.
  - `feel.exit`: `{ easing: "cubic-bezier(0.55, 0, 1, 0.45)", duration: 140 }`, for accelerating exits.
- **Minimal example**:
  ```js
  import { feel } from "./motion-kit.js";
  el.animate([{ opacity: 0 }, { opacity: 1 }], feel.out);
  ```
- **Reduced motion**: `feel` itself is a plain parameter object; when passed to `play`, `enter`, `exit`, `flip`, each function strips translate and scale automatically.

## `spring`

- **Purpose**: computes a CSS `linear()` sample curve and settle duration (ms) on the fly from the undamped period `response` (seconds) and bounce factor `bounce` (`0–0.9`), same algorithm as `scripts/spring.mjs`.
- **Parameters**:
  - `response` (`number`, required): response period (seconds); smaller is crisper.
  - `bounce` (`number`, default `0`): bounce factor; `0` is critically damped with no overshoot.
  - `velocity` (`number`, default `0`): relative starting velocity, in "full travels per second", positive toward the target. Pass it when a spring follows a gesture release so the animation starts at the finger's speed; [`drag`](#drag) already computes it for you.
  - Returns `{ easing: "linear(...)", duration: ms }`.
- **Minimal example**:
  ```js
  import { spring, play } from "./motion-kit.js";
  const softPop = spring(0.36, 0.2);
  await play(badge, [{ scale: "0.88" }, { scale: "1" }], { feel: softPop });
  ```
- **Reduced motion**: used with `play()`, only `opacity` in the keyframes is kept automatically.

## `reduced`

- **Purpose**: reads live whether the system's "reduce motion" (`prefers-reduced-motion: reduce`) is on.
- **Parameters**: none. Returns `boolean`.
- **Minimal example**:
  ```js
  import { reduced } from "./motion-kit.js";
  if (reduced()) { counter.textContent = targetValue; return; }
  ```
- **Reduced motion**: returns `true` when on, `false` when off or without `matchMedia`.

## `play`

- **Purpose**: plays Web Animations keyframes on an element. If a `motion-kit` animation is running on the same element, it takes the current computed style as the new start for a smooth relay, and clears finished old animations.
- **Parameters**:
  - `el` (`Element`): target DOM element.
  - `frames` (`Keyframe[]`): Web Animations keyframe array.
  - `options.feel` (`string | { easing, duration }`, default `"glide"`): feel name (`"snap" | "glide" | "flow" | "pop" | "out" | "exit"`) or an object returned by `spring()`.
  - `options.duration` (`number`, optional): overrides the feel preset duration (ms).
  - `options.delay` (`number`, default `0`): delay in ms.
  - `options.fill` (`FillMode`, default `"both"`): fill mode.
  - Returns `Promise<Animation>`.
- **Minimal example**:
  ```js
  import { play } from "./motion-kit.js";
  await play(input, [
    { translate: "0 0" },
    { translate: "-6px 0", offset: 0.25 },
    { translate: "5px 0", offset: 0.55 },
    { translate: "0 0" },
  ], { feel: "out", duration: 260 });
  ```
- **Reduced motion**: `frames` are filtered automatically to keyframes holding only `opacity` and `offset`, with no translate, scale or morph.

## `press`

- **Purpose**: binds press feedback to a button or interactive card: on pointer down (or Space/Enter on focus) it shrinks to `scale` within `90ms`, and springs back to `1` with `snap` on release or leave. It animates the separate `scale` property, so the element's own hover offset written with `transform` still works; the animation is removed once the spring-back finishes, and leaving without a press plays no spring-back.
- **Parameters**:
  - `el` (`Element`): clickable element.
  - `options.scale` (`number`, default `0.97`): scale on press (`0.95` for small icon buttons, `0.985` for large cards).
  - Returns a `() => void` teardown function.
- **Minimal example**:
  ```js
  import { press } from "./motion-kit.js";
  const dispose = press(document.querySelector(".save-btn"), { scale: 0.97 });
  ```
- **Reduced motion**: the underlying `play()` strips `scale`, so pressing produces no scale movement.

## `enter`

- **Purpose**: brings an element into place from an offset of `distance` px in the given direction, starting scale `scale` and transparent; sets `el.hidden` to `false` automatically when called.
- **Parameters**:
  - `el` (`Element`): entering element.
  - `options.from` (`"up" | "down" | "left" | "right" | "none"`, default `"up"`): entrance motion direction (`"up"` means rising into place from `+distance` below).
  - `options.distance` (`number`, default `10`): starting offset in px (suggested `6–14`).
  - `options.scale` (`number`, default `1`): starting scale (`0.96` suggested for overlays).
  - `options.feel` (`string | object`, default `"glide"`): feel preset.
  - `options.delay` (`number`, default `0`): delay in ms.
  - `options.origin` (`string`, optional): sets `el.style.transformOrigin`, pointing at the position that triggered it (e.g. `"top left"`).
  - Returns `Promise<Animation>`.
- **Minimal example**:
  ```js
  import { enter } from "./motion-kit.js";
  await enter(popover, { from: "down", distance: 6, scale: 0.96, origin: "top left" });
  ```
- **Reduced motion**: no `translate` or `scale`, only an in-place `opacity: 0 → 1` fade.

## `exit`

- **Purpose**: makes an element exit with acceleration. Duration is automatically `65%` of the matching enter feel (capped at `260ms`), with the curve fixed to `feel.exit`; after finishing normally it sets `el.hidden = true` (or removes it from the DOM).
- **Parameters**:
  - `el` (`Element`): exiting element.
  - `options.to` (`"down" | "up" | "left" | "right"`, default `"down"`): exit direction.
  - `options.distance` (`number`, default `6`): exit travel in px.
  - `options.scale` (`number`, default `1`): end scale (`0.96` for dialogs or list rows).
  - `options.feel` (`string | object`, default `"glide"`): the enter feel used as reference for the 65% exit duration.
  - `options.remove` (`boolean`, default `false`): when `true`, calls `el.remove()` after the animation ends normally.
  - Returns `Promise<Animation>`.
- **Minimal example**:
  ```js
  import { exit } from "./motion-kit.js";
  await exit(toast, { to: "down", distance: 8, scale: 0.96, remove: true });
  ```
- **Reduced motion**: no translate or scale, only an `opacity: 1 → 0` fade; the node is still hidden or removed afterwards.

## `stagger`

- **Purpose**: calls `enter()` on a group of elements one after another; when many elements would push the total beyond `maxTotal` (default `800ms`), adjacent intervals are compressed proportionally.
- **Parameters**:
  - `els` (`Iterable<Element>`): a NodeList or element array.
  - `options.gap` (`number`, default `60`): ideal interval between items (ms).
  - `options.maxTotal` (`number`, default `800`): cap on total time from the first item starting to the last one settling (ms).
  - Other parameters as in `enter()` (`from`, `distance`, `scale`, `feel`, `delay`, `origin`).
  - Returns `Promise<Animation[]>`.
- **Minimal example**:
  ```js
  import { stagger } from "./motion-kit.js";
  await stagger(document.querySelectorAll(".hero-step"), { gap: 60, distance: 10, feel: "flow" });
  ```
- **Reduced motion**: each element only fades in, no staggered translate or scale.

## `measure`

- **Purpose**: before a DOM reflow, container change or resize, measures the element's current viewport rect `{ x, y, w, h }` and corner `radius`, for `flip()` to do the shared-element morph.
- **Parameters**:
  - `el` (`Element`): element to measure.
  - Returns `{ x: number, y: number, w: number, h: number, radius: string }`.
- **Minimal example**:
  ```js
  import { measure, flip } from "./motion-kit.js";
  const first = measure(card);
  card.classList.add("is-expanded");
  await flip(card, first);
  ```
- **Reduced motion**: a pure read, unaffected.

## `flip`

- **Purpose**: the smallest unit of shared elements and in-component one takes (First-Last-Invert-Play). Morphs `el` smoothly from `first`'s position, size and corner radius to its current position and size in the document flow.
- **Parameters**:
  - `el` (`Element`): target element in its new layout position.
  - `first` (`Element | { x, y, w, h, radius }`): the snapshot `measure()` took before the change, or another source element (e.g. a thumbnail in a list).
  - `options.feel` (`string | object`, default `"glide"`): morph feel (`"glide"` for in-list fill-ins, `"flow"` for large images flying across regions).
  - `options.radius` (`boolean`, default `true`): whether to interpolate `borderRadius` too.
  - Returns `Promise<Animation | void>`. The animation is removed when done and the element goes back to its own styles, so `transform` or `transform-origin` set later are not covered.
- **Minimal example**:
  ```js
  import { flip } from "./motion-kit.js";
  detailHero.hidden = false;
  await flip(detailHero, clickedThumb, { feel: "flow" });
  ```
- **Reduced motion**: no cross-position translate or scale morph; degrades automatically to a short fade-in of the target element (`opacity: 0 → 1`, `feel.out`).

## `morphClip`

- **Purpose**: continuous morph: uses `clip-path: inset(... round ...)` to grow `el`'s visible area from the position and corner radius of `from` (a DOM element or a `{ x, y, w, h }` screen rect) into `el` itself (folding back into `from` when `reverse: true`). Clipping instead of `scale` keeps corners and inner text from stretching during expand and fold, suiting "button grows into a panel", "progress bar shrinks into a circle at its right end", "a whole page grows out of a button".
- **Parameters**:
  - `el` (`Element`): target DOM element at its fully expanded size.
  - `from` (`Element | { x: number, y: number, w: number, h: number }`): start element (e.g. the trigger button) or screen rect.
  - `options.feel` (`string | object`, default `"glide"`): feel preset when expanding; folding back (`reverse: true`) always uses the `feel.exit` accelerating curve at `50%` of that feel's duration.
  - `options.radius` (`number`, default `12`): corner radius in px of `el` fully expanded.
  - `options.fromRadius` (`number`, default `999`): corner radius in px of the small form (start or fold-back end) (`999` means circle/pill).
  - `options.reverse` (`boolean`, default `false`): when `true`, folds from the full panel back into `from`.
  - Returns `Promise<Animation>`.
- **Minimal example**:
  ```js
  import { morphClip } from "./motion-kit.js";
  panel.hidden = false;
  await morphClip(panel, triggerBtn, { feel: "glide", radius: 14, fromRadius: 999 });
  // On close, fold back into the trigger button the same way, faster
  await morphClip(panel, triggerBtn, { feel: "glide", radius: 14, fromRadius: 999, reverse: true });
  panel.hidden = true;
  ```
- **Reduced motion**: no `clip-path` animation; degrades automatically to a `feel.out` (`200ms`) in-place opacity fade in (`0 → 1`) or out (`1 → 0`).

## `countTo`

- **Purpose**: rolls a number from `from` to `to` with a cubic deceleration curve (`1 - (1 - k)^3`, fast at first, the last digit settling steadily), updating `el.textContent` each frame via `requestAnimationFrame`.
- **Parameters**:
  - `el` (`Element`): DOM element showing the number.
  - `from` (`number`): start value (pass the old value when updating an existing metric, never re-roll from zero).
  - `to` (`number`): target value.
  - `options.duration` (`number`, default `480`): total count duration (ms).
  - `options.format` (`(v: number) => string`, default `(v) => Math.round(v).toLocaleString()`): number formatter (customize decimals, currency symbol or unit).
  - Returns `Promise<void>`, resolving when the final value is reached.
- **Minimal example**:
  ```js
  import { countTo } from "./motion-kit.js";
  await countTo(balanceEl, 1280, 1640, { duration: 480, format: (v) => `¥${Math.round(v).toLocaleString()}` });
  ```
- **Reduced motion**: no per-frame digit jumping; sets `el.textContent` to `format(to)` at once and resolves.

## `scrub`

- **Purpose**: drives the one-take narrative of a sticky scroll area (tall outer `section`, one sticky screen inside). Scroll progress `p` (`0–1`) is smoothed with exponential damping inertia and `render(p)` is called each frame.
- **Parameters**:
  - `section` (`Element`): outer container providing the scroll travel (height must exceed `100vh`).
  - `render` (`(p: number) => void`): pure render function updating stage styles from `0–1` progress.
  - `options.follow` (`number`, default `0.16`): per-frame damping factor for chasing the target progress.
  - `options.still` (`number`, default `0.45`): progress point frozen when motion is reduced.
  - Returns a `() => void` function removing the scroll and window listeners.
- **Minimal example**:
  ```js
  import { scrub, segment, ease, lerp } from "./motion-kit.js";
  const stop = scrub(document.querySelector("#onetake"), (p) => {
    const t = ease(segment(p, 0.2, 0.6));
    card.style.translate = `0 ${lerp(40, 0, t)}px`;
  });
  ```
- **Reduced motion**: no scroll following; calls `render(still)` once at init, resting on the keyframe with the most complete information.

## `drag`

- **Purpose**: lets an element follow the finger along one axis, for bottom sheets, swipe-left rows, pull to refresh, edge back and carousels. It does the four things follow-the-finger most often gets wrong:
  1. **Follows on press**: the pointer is captured, so a finger sliding off the element is not lost; pressing during a spring-back takes over from the current position, no jump.
  2. **Resistance past the bounds**: beyond `[min, max]` it rubber-bands (see [`rubber`](#rubber)), heavier the farther you pull.
  3. **Velocity-projected landing**: on release it computes velocity (`px/ms`) from the last `100ms` of the track, projects the landing point `project` ms ahead, then snaps to the nearest stop. A short drag with a quick flick still reaches the next stop.
  4. **Velocity hand-off**: the snapping spring starts at the release velocity, not from rest.
- **Parameters**:
  - `el` (`Element`): the dragged element; movement is written to its `translate` (not `transform`).
  - `options.axis` (`"x" | "y"`, default `"y"`): drag direction. The other axis still goes to page scrolling (`touch-action` is set on the handle automatically, never overriding an existing value).
  - `options.min` / `options.max` (`number`, default `0`): allowed travel range (px). When equal, any drag counts as out of bounds, suiting pull to refresh.
  - `options.snaps` (`number[]`, optional): positions it may rest at after release. Without it, it stops at the projected point (clamped to range), suiting free drag with inertia.
  - `options.feel` (`"snap" | "glide" | "flow" | "pop"`, default `"glide"`): feel used for snapping.
  - `options.handle` (`Element`, default `el`): start drags only on the handle, e.g. the bar on top of a panel or the drag zone on the page's left edge.
  - `options.project` (`number`, default `140`): projection time (ms). Larger makes it easier to fling to distant stops.
  - `options.onMove` (`(pos: number) => void`): called on every position change, every frame during the spring-back. Update the mask, indicator or page below that follow it here.
  - `options.onRelease` (`({ pos, velocity, projected, target }) => number | void`): called on release; returning a number rewrites the landing point (e.g. rest at the refresh position once pull passes the threshold).
  - `options.onSettle` (`(pos: number) => void`): called once settled. Put the real business switch (route back, mark expanded) here.
  - Returns `{ get(), set(value, animate = true), destroy() }`: read the current position; go to a stop directly without a gesture (for buttons, keyboard and accessibility); remove listeners.
- **Minimal example**:
  ```js
  import { drag } from "./motion-kit.js";
  const sheet = drag(document.querySelector(".sheet"), {
    axis: "y", min: 0, max: 320, snaps: [0, 160, 320],
    handle: document.querySelector(".sheet-handle"),
    onMove: (y) => backdrop.style.opacity = String(1 - y / 320),
    onSettle: (y) => { if (y === 320) closeSheet(); },
  });
  closeButton.addEventListener("click", () => sheet.set(320)); // there must be an equivalent control besides the gesture
  ```
- **Reduced motion**: following the finger stays (the user is moving it); after release or `set()` it goes straight into place with no spring-back.
- **Check**: `motion_check.mjs` will not drag for you. Give each stop a button or keyboard entry and check the snap animation with `--action "click:<button>"`; confirm following, out-of-bounds resistance, flick-to-next-stop and takeover during spring-back by dragging once by hand or on a real device.

## `rubber`

- **Purpose**: rubber-band conversion past the bounds: going `over` px past the bound moves only `rubber(over)` px on screen; the farther you pull the smaller the increment, at most about `limit` px extra. Used inside `drag()`; call it separately when writing gestures `drag()` does not cover, such as pinch zoom or a 2D canvas.
- **Parameters**: `over` (`number`, px past the bound), `limit` (`number`, default `120`).
- **Minimal example**:
  ```js
  import { rubber } from "./motion-kit.js";
  const shown = raw > max ? max + rubber(raw - max) : raw;
  ```

## `segment`

- **Purpose**: crops and normalizes global scroll or time progress `p` (`0–1`) to the `0–1` local progress of subrange `[a, b]`.
- **Parameters**: `p` (current total progress), `a` (start, e.g. `0.18`), `b` (end, e.g. `0.40`). Returns a `number` clamped to `[0, 1]`.
- **Minimal example**:
  ```js
  import { segment } from "./motion-kit.js";
  const act2 = segment(p, 0.18, 0.40);
  ```
- **Reduced motion**: a pure math function; computes the frozen value from the still progress `still` passed to `scrub()`.

## `ease`

- **Purpose**: cubic ease-in-out interpolation (`easeInOutCubic`), turning the linear local progress `t` (`0–1`) cut by `segment()` into curved progress that starts and stops softly.
- **Parameters**: `t` (a value in `0–1`). Returns a `number` in `0–1`.
- **Minimal example**:
  ```js
  import { segment, ease } from "./motion-kit.js";
  const t = ease(segment(p, 0.1, 0.5));
  ```
- **Reduced motion**: a pure math function, no side effects.

## `lerp`

- **Purpose**: linear interpolation between values `a` and `b` by progress `t` (`0–1`).
- **Parameters**: `a` (start value), `b` (end value), `t` (progress). Returns `a + (b - a) * t`.
- **Minimal example**:
  ```js
  import { lerp } from "./motion-kit.js";
  el.style.borderRadius = `${lerp(8, 24, t)}px`;
  ```
- **Reduced motion**: a pure math function, no side effects.

## `lerpRect`

- **Purpose**: interpolates coordinates and size linearly together between two rects `{ x, y, w, h }` by progress `t` (`0–1`), for the continuous morph of a floating subject in a scroll one take.
- **Parameters**: `a` (start rect), `b` (end rect), `t` (progress `0–1`). Returns `{ x, y, w, h }`.
- **Minimal example**:
  ```js
  import { lerpRect } from "./motion-kit.js";
  const r = lerpRect(slotThumb, slotDetail, t);
  Object.assign(floatEl.style, { left: `${r.x}px`, top: `${r.y}px`, width: `${r.w}px`, height: `${r.h}px` });
  ```
- **Reduced motion**: a pure math function; with `scrub()` it computes the rect for the `still` keyframe directly.
