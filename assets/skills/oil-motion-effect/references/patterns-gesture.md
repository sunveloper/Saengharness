# Gesture and touch motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Pull to refresh](#pull-to-refresh)
- [Swipe a list row left to reveal actions](#swipe-a-list-row-left-to-reveal-actions)
- [Pinch-zoom image](#pinch-zoom-image)
- [Draggable snapping bottom sheet](#draggable-snapping-bottom-sheet)
- [Long-press context menu](#long-press-context-menu)
- [Edge back gesture](#edge-back-gesture)
- [2D canvas drag and zoom](#2d-canvas-drag-and-zoom)

## Pull to refresh

- **Purpose**: feedback and origin. The further the finger pulls down the more resistance there is; the indicator locks with a click past the threshold, springs back to the refresh slot on release, and folds to zero when done.
- **Feel**: write displacement directly while following the hand, with no transition; the rebound to the refresh position on release and the fold-away both use `glide`, carrying the velocity at the moment of release.
- **How**: the list's only legal position is `0`, and any pull down is out of bounds, with resistance from the `drag()` rubber band (heavier the further you pull). Past the `40px` threshold the arrow flips and the text changes to "Release to refresh"; on release past the threshold it stops at the `34px` refresh position, otherwise it springs back to `0`. The indicator's opacity and size follow the pull distance directly (`--pull`), with no separate transition. In a real page only take over when the list is scrolled to the top (`scrollTop === 0`), otherwise hand control back to scrolling.
- **Code**: 

```html
<div class="ptr-box" data-state="idle">
  <div class="ptr-stage">
    <div class="ptr-indicator"><span class="ptr-arr">↓</span><span class="ptr-txt">Pull to refresh</span></div>
    <div class="ptr-list">
      <div class="ptr-item">Gallery updates today · 12 items</div>
      <div class="ptr-item">Motion samples awaiting review · 3 items</div>
    </div>
  </div>
  <button class="ptr-sim" type="button">Refresh directly, no gesture</button>
</div>
```

```css
.ptr-box { width: 280px; }
.ptr-stage { position: relative; height: 118px; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 12px; background: #f4f4f5; overflow: hidden; }
.ptr-indicator { position: absolute; inset-inline: 0; top: 10px; display: flex; justify-content: center; align-items: center; gap: 6px; font-size: 12px; color: #52525b; opacity: var(--pull, 0); scale: calc(0.92 + 0.08 * var(--pull, 0)); }
.ptr-arr { display: inline-block; transition: rotate var(--spring-snap-duration) var(--spring-snap); }
.ptr-list { position: relative; z-index: 1; height: 100%; padding: 10px; background: #fff; display: grid; gap: 6px; align-content: start; cursor: grab; user-select: none; }
.ptr-item { padding: 8px 10px; border: 1px solid #e4e4e7; border-radius: 8px; font-size: 12px; }
.ptr-box[data-state="armed"] .ptr-arr, .ptr-box[data-state="loading"] .ptr-arr { rotate: 180deg; }
.ptr-sim { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ptr-sim:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .ptr-arr { transition: none; } }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.ptr-box').forEach((box) => {
  const txt = box.querySelector('.ptr-txt');
  const THRESHOLD = 40, REST = 34;
  let busy = false;
  const show = (state, text) => { box.dataset.state = state; txt.textContent = text; };
  const done = () => { busy = false; show('idle', 'Pull to refresh'); ctl.set(0); };
  const start = () => { busy = true; show('loading', 'Syncing latest samples…'); setTimeout(done, 900); }; // call done when the real request finishes
  const ctl = drag(box.querySelector('.ptr-list'), {
    axis: 'y', min: 0, max: 0, snaps: [0], // the only legal position is 0; pulling down comes with rubber-band resistance
    onMove: (y) => {
      box.style.setProperty('--pull', Math.min(1, Math.max(0, y / THRESHOLD)).toFixed(3));
      if (!busy) show(y >= THRESHOLD ? 'armed' : 'idle', y >= THRESHOLD ? 'Release to refresh' : 'Pull to refresh');
    },
    onRelease: ({ pos }) => {
      if (busy) return REST;
      if (pos < THRESHOLD) return 0;
      start();
      return REST;
    },
  });
  box.querySelector('.ptr-sim').addEventListener('click', () => { if (!busy) { start(); ctl.set(REST); } });
});
```

- **Common mistakes**: no damping on pull-down, so the list drops as many pixels as the finger pulls, like going off the rails; hard-jumping back to the top on release with no refresh hold position; "simulating" the pull with a button or timer so there is no hand-following at all when pulled by hand.
- **Reduced motion**: keep the hand-following pull (the user is moving it themselves); after release go directly to the refresh position, and directly to zero when done, with no rebound.
- **Check**: `--action "click:.ptr-sim"`. In the frames the list moves down, the indicator appears, then folds back to zero; while recording frames the animation is slowed but the timer is not, so the stretch held at the refresh position gets compressed; to see the hold add `--timeline 2500@.ptr-box` to record in real time. Drag once by hand or on a real device to confirm the hand-following and rubber band: heavier the more you pull, the arrow flips past the threshold, and below the threshold it springs back on release.

## Swipe a list row left to reveal actions

- **Purpose**: origin and feedback. The row content is pushed left by the finger, and the archive and delete buttons hidden beneath are revealed with a slight scale following.
- **Feel**: write displacement directly while following the hand; on release snap to the open position (`-116px`) or closed position (`0px`) with `snap`, carrying the release velocity.
- **How**: the action area is pinned at the bottom right of the row, and the foreground row is dragged horizontally by `drag()` within `[-116, 0]`, with a rubber band past both ends. On release do not look at "past halfway", look at which detent the velocity-projected landing point is nearer to: a light flick opens or closes it. The back-layer buttons' size and opacity follow the reveal ratio directly (`--reveal`). Only one row is open at a time; pressing another row first closes the open one. Click and keyboard Enter open and close it as well.
- **Code**: 

```html
<div class="swipe-row" data-open="false">
  <div class="swipe-actions" aria-hidden="true">
    <button class="sw-act is-arch" type="button">Archive</button>
    <button class="sw-act is-del" type="button">Delete</button>
  </div>
  <button class="swipe-front" type="button">
    <span>Motion review checklist · v2.4</span>
    <small>Swipe left or click to reveal actions ◂</small>
  </button>
</div>
```

```css
.swipe-row { position: relative; width: 280px; height: 48px; border: 1px solid #e4e4e7; border-radius: 10px; background: #18181b; overflow: hidden; }
.swipe-actions { position: absolute; inset: 0 0 0 auto; width: 116px; display: grid; grid-template-columns: 1fr 1fr; }
.sw-act { border: 0; font: inherit; font-size: 12px; color: #fff; cursor: pointer; scale: calc(0.92 + 0.08 * var(--reveal, 0)); opacity: calc(0.6 + 0.4 * var(--reveal, 0)); }
.sw-act.is-arch { background: #3f3f46; }
.sw-act.is-del { background: #dc2626; }
.swipe-front { position: relative; z-index: 1; display: flex; align-items: center; justify-content: space-between; width: 100%; height: 100%; padding: 0 12px; border: 0; background: #fff; font: inherit; font-size: 13px; cursor: grab; user-select: none; }
.swipe-front small { color: #71717a; font-size: 11px; }
```

```js
import { drag } from "./motion-kit.js";

const OPEN = -116;
const rows = [];
document.querySelectorAll('.swipe-row').forEach((row) => {
  const front = row.querySelector('.swipe-front');
  const ctl = drag(front, {
    axis: 'x', min: OPEN, max: 0, snaps: [OPEN, 0], feel: 'snap',
    onMove: (x) => row.style.setProperty('--reveal', Math.min(1, Math.max(0, x / OPEN)).toFixed(3)),
    onSettle: (x) => { row.dataset.open = x === OPEN; },
  });
  rows.push(ctl);
  front.addEventListener('pointerdown', () => rows.forEach((other) => { if (other !== ctl && other.get() !== 0) other.set(0); }));
  front.addEventListener('click', () => ctl.set(ctl.get() === OPEN ? 0 : OPEN)); // the click after a drag has been swallowed by drag(), so no accidental trigger
});
```

- **Common mistakes**: judging only by whether the position at release is past halfway, so a quick flick gets bounced back; leaving seven or eight rows open at once without auto-closing the previous one; pushing the foreground layer with `margin-left` and causing reflow every frame; toggling only by click, finger drag does nothing.
- **Reduced motion**: keep follow-the-hand dragging; after release the foreground layer goes directly to `-116px` or `0` with no rebound. You can also show the action icons permanently on the right of the row.
- **Check**: `--action "click:.swipe-front"`. In the frames the white foreground row moves left cleanly to reveal the two-color action blocks behind, and a second click settles it back smoothly; confirm hand-following, overscroll resistance and light-flick open/close by dragging once by hand or on a real device.

## Pinch-zoom image

- **Purpose**: feedback and origin. Zoom in around the pinch center (or double-tap point) to see detail, and on release out of bounds fall back elastically to the legal scale range `[1, 2.5]`.
- **Feel**: while pinching with the hand, drive `scale` and `translate` directly with no transition; the out-of-bounds rebound on release or the double-tap scale toggle uses `glide`.
- **How**: `transform-origin` is fixed at the top-left and the focal point is entirely folded into the displacement: scaling from the old scale to the new one around a point in the viewport, `displacement = focal - (focal - old displacement) × new scale / old scale`, so the content under the focal point stays pinned under the finger. The ratio of the two fingers' distance decides the scale and the midpoint decides the focal point; beyond `[1, 2.5]` the rubber band gives resistance and it springs back to the boundary on release. After zooming in, one finger can pan, and on release the displacement is clamped back so the background outside the image is never exposed. Double-tap toggles between `1×` and `1.85×`, and trackpad pinch (a wheel event with `ctrlKey`) works the same.
- **Code**: 

```html
<div class="pinch-box" data-zoom="false">
  <div class="pinch-viewport">
    <div class="pinch-art"><span class="pinch-badge">Pinch · double-tap to zoom</span></div>
  </div>
  <button class="pinch-btn" type="button">Zoom in / reset</button>
</div>
```

```css
.pinch-box { width: 280px; }
.pinch-viewport { position: relative; height: 124px; margin-bottom: 10px; border-radius: 12px; overflow: hidden; border: 1px solid #e4e4e7; background: #18181b; touch-action: none; cursor: zoom-in; }
.pinch-box[data-zoom="true"] .pinch-viewport { cursor: grab; }
.pinch-art { width: 100%; height: 100%; background: radial-gradient(circle at 58% 42%, #d6c3a5 0%, #5b7065 48%, #1f2a24 100%); display: grid; place-items: center; transform-origin: 0 0; user-select: none; transition: scale var(--spring-glide-duration) var(--spring-glide), translate var(--spring-glide-duration) var(--spring-glide); }
.pinch-art.is-live { transition: none; }
.pinch-badge { padding: 3px 9px; border-radius: 999px; background: rgba(24,24,27,.68); color: #fff; font-size: 11px; }
.pinch-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.pinch-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .pinch-art { transition: none; } }
```

```js
import { rubber } from "./motion-kit.js";

document.querySelectorAll('.pinch-box').forEach((box) => {
  const view = box.querySelector('.pinch-viewport'), art = box.querySelector('.pinch-art');
  const MIN = 1, MAX = 2.5, DOUBLE = 1.85;
  let scale = 1, x = 0, y = 0, base = null;
  const pts = new Map();
  const local = (e) => { const r = view.getBoundingClientRect(); return { x: e.clientX - r.left, y: e.clientY - r.top }; };
  const dist = () => { const [a, b] = [...pts.values()]; return Math.hypot(a.x - b.x, a.y - b.y) || 1; };
  // live true: finger still on screen, write styles directly; false: on release or button click, transition into place with glide
  const apply = (live) => { art.classList.toggle('is-live', live); art.style.scale = String(scale); art.style.translate = `${x}px ${y}px`; box.dataset.zoom = scale > 1.01; };
  // zoom to next around the focal point (px, py): the content under the focal point does not move
  const zoomAt = (px, py, next) => { const k = next / scale; x = px - (px - x) * k; y = py - (py - y) * k; scale = next; };
  const settle = () => {
    const w = view.clientWidth, h = view.clientHeight;
    if (scale < MIN) zoomAt(w / 2, h / 2, MIN);
    if (scale > MAX) zoomAt(w / 2, h / 2, MAX);
    x = Math.min(0, Math.max(w - w * scale, x));
    y = Math.min(0, Math.max(h - h * scale, y));
    apply(false);
  };
  view.addEventListener('pointerdown', (e) => {
    try { view.setPointerCapture(e.pointerId); } catch { /* pointer already lifted */ }
    pts.set(e.pointerId, local(e));
    // record the finger distance and scale as the baseline the moment the second finger lands; recording at the first move would miss the distance the first finger already travelled
    base = pts.size === 2 ? { dist: dist(), scale } : null;
  });
  view.addEventListener('pointermove', (e) => {
    if (!pts.has(e.pointerId)) return;
    const prev = pts.get(e.pointerId), now = local(e);
    pts.set(e.pointerId, now);
    if (pts.size === 1 && scale > 1) { x += now.x - prev.x; y += now.y - prev.y; apply(true); } // single-finger pan after zooming in
    if (pts.size === 2 && base) {
      const [a, b] = [...pts.values()];
      let next = (base.scale * dist()) / base.dist;
      if (next < MIN) next = MIN - rubber((MIN - next) * 100, 40) / 100;      // resistance when pinched too far
      else if (next > MAX) next = MAX + rubber((next - MAX) * 100, 60) / 100;
      zoomAt((a.x + b.x) / 2, (a.y + b.y) / 2, next);
      apply(true);
    }
  });
  ['pointerup', 'pointercancel'].forEach((type) => view.addEventListener(type, (e) => {
    if (!pts.delete(e.pointerId)) return;
    base = null;
    if (!pts.size) settle();
  }));
  const toggle = (px, py) => { if (scale > 1.01) { scale = 1; x = 0; y = 0; } else zoomAt(px, py, DOUBLE); settle(); };
  view.addEventListener('dblclick', (e) => { const p = local(e); toggle(p.x, p.y); });
  view.addEventListener('wheel', (e) => {       // trackpad pinch
    if (!e.ctrlKey) return;
    e.preventDefault();
    const p = local(e);
    zoomAt(p.x, p.y, Math.min(MAX, Math.max(MIN, scale * Math.exp(-e.deltaY * 0.01))));
    settle();
  }, { passive: false });
  box.querySelector('.pinch-btn').addEventListener('click', () => toggle(view.clientWidth * 0.58, view.clientHeight * 0.42));
});
```

- **Common mistakes**: the zoom origin locked at the top-left `0 0` or the exact center, so after zooming in the area the user wants to see flies off screen; no boundary rebound on release, leaving the image stamp-sized in a corner; dragging after zoom until the background outside the image shows; only double-tap toggling, two-finger pinch does nothing.
- **Reduced motion**: keep hand-following pinch; on release, double-tap and button click go directly to the target scale and displacement with no transition.
- **Check**: `--action "click:.pinch-btn"`. In the frames the canvas zooms smoothly to `1.85` times around the focal point, and 

## Draggable snapping bottom sheet

- **Purpose**: origin and feedback. The panel follows the hand up and down, and on release looks at both the **current position** and the **flick velocity**, snapping cleanly to one of three detents: "half-screen preview", "full-screen expand" or "collapsed".
- **Feel**: write displacement directly while following the hand; the release snap uses `glide`, with the spring starting from the velocity at the moment of release, not from rest.
- **How**: for panels that only open and close by button tap and need no dragging use [Bottom sheets and drawers](patterns-transition.md#bottom-sheets-and-drawers), and do not mix the two approaches on one panel. Set three snap positions (fully open `0px`, half screen `56px`, low `98px`) and hand them to `drag()`:
  - **Hand-following**: follows as soon as pressed, the pointer is captured and not lost even when the finger slides off the panel; if pressed while the panel is rebounding, take over from the current position without a jump.
  - **Out of bounds**: pulling past the highest or lowest detent has rubber-band resistance, heavier the further you pull.
  - **Projection**: on release compute the velocity (`px/ms`) from the last `100ms` of trajectory, predict the landing `projected = current position + velocity × 140`, and snap to the detent nearest the predicted landing. Even if pulled down only `18px`, a quick flick lands directly on the next detent.
  - **Velocity handoff**: the snap animation's spring starts with the release velocity, so a fast flick travels fast, with no pause between hand and animation.
- **Code**: 

```html
<div class="snap-sheet">
  <div class="ss-stage">
    <div class="ss-backdrop">Map base · 3 sketch spots</div>
    <div class="ss-card">
      <div class="ss-handle"></div>
      <div class="ss-title">Current detent: <b class="ss-label">Half-screen preview</b></div>
    </div>
  </div>
  <div class="ss-controls">
    <button class="ss-flick-up" type="button">Expand to full screen</button>
    <button class="ss-flick-down" type="button">Collapse to bottom</button>
  </div>
</div>
```

```css
.snap-sheet { width: 280px; }
.ss-stage { position: relative; height: 148px; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 12px; background: #e4e4e7; overflow: hidden; }
.ss-backdrop { padding: 12px; font-size: 12px; color: #52525b; }
.ss-card { position: absolute; inset: 14px 0 -120px; padding: 8px 14px; border-radius: 14px 14px 0 0; background: #fff; box-shadow: 0 -6px 20px rgba(0,0,0,.08); cursor: grab; user-select: none; touch-action: none; }
.ss-handle { width: 32px; height: 4px; margin: 0 auto 8px; border-radius: 99px; background: #d4d4d8; }
.ss-title { font-size: 12px; color: #18181b; }
.ss-controls { display: flex; gap: 8px; }
.ss-controls button { padding: 7px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ss-controls button:active { scale: 0.96; }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.snap-sheet').forEach((sheet) => {
  const label = sheet.querySelector('.ss-label');
  const DETENTS = [[0, 'Full-screen expand'], [56, 'Half-screen preview'], [98, 'Bottom collapsed']];
  const ctl = drag(sheet.querySelector('.ss-card'), {
    axis: 'y', min: 0, max: 98, snaps: DETENTS.map(([y]) => y),
    onSettle: (y) => { label.textContent = DETENTS.find(([at]) => at === y)?.[1] ?? ''; },
  });
  ctl.set(56, false); // start at half screen, no animation
  sheet.querySelector('.ss-flick-up').addEventListener('click', () => ctl.set(0));   // every detent is reachable without a gesture
  sheet.querySelector('.ss-flick-down').addEventListener('click', () => ctl.set(98));
});
```

- **Common mistakes**: judging only by whether the absolute coordinate at release is past halfway, so a user's quick downward flick gets bounced back to the top because the displacement did not pass halfway, a very stiff feel; the animation starting from rest after release, with a pause between hand and panel; "simulating" up and down flicks with buttons so the panel does not move when really dragged by hand; no extra stretch beneath the panel, so pulling up out of bounds exposes the base map behind (the sample leaves `-120px` at the `inset` bottom).
- **Reduced motion**: keep follow-the-hand dragging; after release the panel goes directly to the target detent with no rebound.
- **Check**: `--action "click:.ss-flick-up" --action "click:.ss-flick-down"`. In the frames the panel rises smoothly to the fully open position, then drops cleanly to the bottom collapsed detent. Confirm the hand-following by hand or on a real device in four ways: it follows as soon as pressed; pulling too far gets heavier; pulling only a short distance but flicking quickly reaches the next detent; pressing during a rebound does not jump.

## Long-press context menu

- **Purpose**: feedback and origin. During the long-press charge the target card shrinks slightly inward, and at the full `380ms` trigger the card bounces lightly up and the menu expands snugly against the card edge.
- **Feel**: the charge shrink uses `380ms --ease-out`; the triggered pop-up menu uses `--ease-out` `200ms`; cancel collapse uses `--ease-exit` `130ms`.
- **How**: pressing starts the timer, and the card eases from `scale: 1` to `0.96` to signal long press recognition; at the full `380ms` the card pops to `1.02` with a shadow added, and the menu expands with `transform-origin: top left` from `scale: 0.95; opacity: 0; translate: 0 -4px`. If the finger is released during timing, moves away more than `8px` (the user actually wants to scroll) or the pointer is taken by the system, cancel immediately and spring back. Long press is not the only entry: right click and the keyboard menu key go through `contextmenu`, keyboard Enter and Space toggle directly, and `Escape` or clicking outside the menu closes it.
- **Code**: 

```html
<div class="ctx-stage" data-open="false">
  <button class="ctx-card" type="button" aria-haspopup="menu">
    <strong>Long-press for the action menu</strong>
    <span>Press and hold, or use right click or Enter</span>
  </button>
  <div class="ctx-menu" role="menu">
    <div class="ctx-item" role="menuitem">Pin this painting</div>
    <div class="ctx-item" role="menuitem">Copy share link</div>
  </div>
</div>
```

```css
.ctx-stage { position: relative; width: 280px; }
.ctx-card { display: grid; gap: 2px; width: 100%; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; font: inherit; text-align: left; cursor: pointer; scale: 1; user-select: none; -webkit-touch-callout: none; transition: scale var(--spring-snap-duration) var(--spring-snap), box-shadow 200ms var(--ease-out); }
.ctx-card strong { font-size: 13px; }
.ctx-card span { font-size: 11px; color: #71717a; }
.ctx-stage[data-state="charging"] .ctx-card { scale: 0.96; transition: scale 380ms var(--ease-out); }
.ctx-stage[data-open="true"] .ctx-card { scale: 1.02; box-shadow: 0 12px 24px rgba(0,0,0,.1); }
.ctx-menu { margin-top: 6px; width: 180px; padding: 4px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; box-shadow: 0 12px 28px rgba(0,0,0,.12); transform-origin: top left; opacity: 0; scale: 0.95; translate: 0 -4px; visibility: hidden; pointer-events: none; transition: opacity 130ms var(--ease-exit), scale 130ms var(--ease-exit), translate 130ms var(--ease-exit), visibility 0s 130ms; }
.ctx-stage[data-open="true"] .ctx-menu { opacity: 1; scale: 1; translate: 0 0; visibility: visible; pointer-events: auto; transition: opacity 180ms var(--ease-out), scale 200ms var(--ease-out), translate 200ms var(--ease-out), visibility 0s; }
.ctx-item { padding: 7px 10px; border-radius: 7px; font-size: 12px; }
@media (prefers-reduced-motion: reduce) { .ctx-card, .ctx-stage[data-state="charging"] .ctx-card, .ctx-stage[data-open="true"] .ctx-card, .ctx-menu { scale: 1; translate: 0 0; transition: opacity 120ms var(--ease-out); } }
```

```js
document.querySelectorAll('.ctx-stage').forEach((stage) => {
  const card = stage.querySelector('.ctx-card');
  const HOLD = 380, SLOP = 8;
  let timer = 0, start = null, fired = false;
  const open = (value) => { stage.dataset.open = value; stage.dataset.state = 'idle'; };
  const cancel = () => { clearTimeout(timer); start = null; if (stage.dataset.state === 'charging') stage.dataset.state = 'idle'; };
  card.addEventListener('pointerdown', (e) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    fired = false;
    if (stage.dataset.open === 'true') return;
    start = { x: e.clientX, y: e.clientY };
    stage.dataset.state = 'charging';
    timer = setTimeout(() => { fired = true; open(true); navigator.vibrate?.(10); }, HOLD);
  });
  card.addEventListener('pointermove', (e) => { if (start && Math.hypot(e.clientX - start.x, e.clientY - start.y) > SLOP) cancel(); });
  ['pointerup', 'pointerleave', 'pointercancel'].forEach((type) => card.addEventListener(type, cancel));
  card.addEventListener('contextmenu', (e) => { e.preventDefault(); cancel(); open(true); }); // right click, keyboard menu key
  card.addEventListener('click', (e) => {
    if (fired) { fired = false; return; }                        // the release after a long press fired does not count as a click
    if (e.detail === 0) open(stage.dataset.open !== 'true');     // keyboard Enter, Space: toggle directly
    else if (stage.dataset.open === 'true') open(false);
  });
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && stage.dataset.open === 'true') { open(false); card.focus(); } });
  addEventListener('pointerdown', (e) => { if (!stage.contains(e.target)) open(false); });
});
```

- **Common mistakes**: the UI not moving at all during the 400ms of long press, so the user thinks they did not hold and lets go; the menu popping from `scale(0)`; the menu popping out when the finger moves slightly to scroll the page; only one entry, long press, so keyboard and mouse users cannot open it; "simulating" long press with click toggling.
- **Reduced motion**: the card does no scale charge, and the menu simply fades in.
- **Check**: `--action "click:.ctx-card"` (the checker's click holds for a short while, enough to trigger a long press). In the frames the card first presses inward, then lifts slightly and the action menu expands along its bottom edge. Confirm two more things by hand: releasing before the full hold springs back with no menu; moving the finger away after holding cancels it.

## Edge back gesture

- **Purpose**: origin. On a right swipe from the left edge the current detail page is pushed right by the finger while the previous page hidden beneath appears in sync from slightly offset on the left; releasing past halfway or with a rightward flick completes the back.
- **Feel**: write displacement directly while following the hand; completing the back or the cancel rebound on release both use `glide`, carrying the release velocity.
- **How**: leave a `24px` wide drag-start zone on the left edge, and only take over when pressed there, never stealing horizontal swipes inside the page. The foreground page is dragged horizontally by `drag()` within `[0, page width]`; the underlying list page's displacement, size and opacity follow the back progress directly (`--back`, parallax factor about `0.25`), and the foreground's left edge carries a soft shadow marking the layer relationship. On release the velocity-projected landing decides back or cancel: a flick back cancels, even past halfway.
- **Code**: 

```html
<div class="edge-back" data-back="false">
  <div class="eb-viewport">
    <div class="eb-under">Previous page · Portfolio list</div>
    <div class="eb-front">Current detail page · swipe right from the left edge →</div>
    <div class="eb-edge" aria-hidden="true"></div>
  </div>
  <button class="eb-btn" type="button">Back / enter again</button>
</div>
```

```css
.edge-back { width: 280px; }
.eb-viewport { position: relative; height: 108px; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 12px; overflow: hidden; background: #18181b; }
.eb-under, .eb-front { position: absolute; inset: 0; display: grid; place-items: center; font-size: 13px; }
.eb-under { background: #f4f4f5; color: #52525b; translate: calc(-24% * (1 - var(--back, 0))) 0; scale: calc(0.97 + 0.03 * var(--back, 0)); opacity: calc(0.75 + 0.25 * var(--back, 0)); }
.eb-front { background: #fff; color: #18181b; box-shadow: -8px 0 24px rgba(0,0,0,.14); user-select: none; }
.eb-edge { position: absolute; inset: 0 auto 0 0; width: 24px; z-index: 2; cursor: grab; touch-action: none; }
.eb-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.eb-btn:active { scale: 0.97; }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.edge-back').forEach((box) => {
  const width = box.querySelector('.eb-viewport').clientWidth; // recreate when the page width changes (rotation, window resize)
  const ctl = drag(box.querySelector('.eb-front'), {
    axis: 'x', min: 0, max: width, snaps: [0, width], handle: box.querySelector('.eb-edge'),
    onMove: (x) => box.style.setProperty('--back', Math.min(1, Math.max(0, x / width)).toFixed(3)),
    onSettle: (x) => { box.dataset.back = x > 0; }, // switch the route for real only here, neither waiting nor racing
  });
  box.querySelector('.eb-btn').addEventListener('click', () => ctl.set(ctl.get() > 0 ? 0 : width));
});
```

- **Common mistakes**: a dead black or blank area underneath on right swipe, with the previous page rendered suddenly only after release; the two layers translating rigidly at 1:1 speed so you cannot tell which is on top; the whole page able to start a drag, fighting with in-page horizontal carousels and left-swipe actions; only a transition for tapping the back button, finger swipe does nothing.
- **Reduced motion**: keep follow-the-hand dragging; after release or a button click complete or cancel directly, with no push-pull rebound.
- **Check**: `--action "click:.eb-btn"`. In the frames the white foreground card slides right off the screen, and the gray list page behind rises in sync from slightly offset and shrunk back to full screen. Drag once by hand or on a real device from the left edge for the hand-following part: the page beneath follows throughout; dragging past halfway and flicking back cancels.

## 2D canvas drag and zoom

- **Purpose**: origin and feedback. On an infinite whiteboard, inspiration gallery or node graph, press the canvas to pan freely in 2D, and after release it glides a stretch along the release velocity before settling; click-to-focus or "reset" settles smoothly with `glide`.
- **When to use / when not to**: for free whiteboards, mood board galleries (Codrops Infinite Canvas style) and architecture topology graphs; never turn an ordinary document or e-commerce product list into a 2D drag canvas, so users do not get lost. A "reset" button must always be fixed in a corner.
- **Feel and exact values**: during dragging `1:1` wired to the pointer; soft bounds `±80px` horizontally and `±45px` vertically, with rubber-band resistance past them; on release project the landing forward `140ms` by the release velocity, clamp it inside the bounds and glide over with `glide` (`497ms`, no overshoot); zoom to `1.14` on focus, back to `1` on reset.
- **How**: the outer viewport gets `overflow: hidden; touch-action: none`, and the inner canvas plane `.pan-plane` moves only `translate` and `scale`. The end state is always written in inline style, and the transition animation only carries it from the current frame to there, leaving no trace once played; so pressing again mid-glide takes over from the current position, and it still arrives with "reduce motion" on. Provide "Move to node B" and "Reset" buttons to cover keyboard and drag-free testing.
- **Code**: 

```html
<div class="pan-canvas">
  <div class="pan-toolbar">
    <span class="pan-coords">Coordinates (0, 0) · 100%</span>
    <div class="pan-actions">
      <button class="pan-focus" type="button">Move to node B</button>
      <button class="pan-reset" type="button">Reset</button>
    </div>
  </div>
  <div class="pan-viewport">
    <div class="pan-plane">
      <div class="pan-node n-a">Node A · Entry check</div>
      <div class="pan-node n-b">Node B · Frame-by-frame slow-mo</div>
      <div class="pan-node n-c">Node C · Plan acceptance</div>
    </div>
  </div>
</div>
```

```css
.pan-canvas { width: 290px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.pan-toolbar { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; font-size: 12px; }
.pan-coords { font-variant-numeric: tabular-nums; color: #71717a; }
.pan-actions { display: flex; gap: 4px; }
.pan-focus, .pan-reset { padding: 4px 9px; border: 1px solid #d4d4d8; border-radius: 6px; background: #faf8f1; color: #18181b; font: inherit; font-size: 11.5px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.pan-focus:active, .pan-reset:active { scale: 0.95; }
.pan-viewport { position: relative; height: 124px; border-radius: 9px; background: radial-gradient(#d4d4d8 1px, transparent 1px) 0 0 / 16px 16px #faf8f1; overflow: hidden; cursor: grab; touch-action: none; user-select: none; }
.pan-plane { position: absolute; inset: -40px; display: flex; align-items: center; justify-content: center; gap: 14px; }
.pan-node { padding: 8px 11px; border-radius: 8px; background: #18221e; color: #faf8f1; font-size: 11.5px; white-space: nowrap; box-shadow: 0 4px 12px rgba(0,0,0,.12); }
.pan-node.n-b { background: #3e5a4b; }
```

```js
import { feel, reduced, rubber } from "./motion-kit.js";

document.querySelectorAll('.pan-canvas').forEach((box) => {
  const vp = box.querySelector('.pan-viewport');
  const plane = box.querySelector('.pan-plane');
  const coords = box.querySelector('.pan-coords');
  const LIMIT = { x: 80, y: 45 }, PROJECT = 140;
  let x = 0, y = 0, s = 1, grab = null, samples = [];
  const write = () => {
    plane.style.translate = `${x}px ${y}px`;
    plane.style.scale = String(s);
    coords.textContent = `Coordinates (${Math.round(x)}, ${Math.round(y)}) · ${Math.round(s * 100)}%`;
  };
  // the position and scale on screen right now (readable mid-glide too)
  const shown = () => {
    const cs = getComputedStyle(plane);
    const [tx = '0', ty = '0'] = cs.translate === 'none' ? [] : cs.translate.split(' ');
    return { x: parseFloat(tx) || 0, y: parseFloat(ty) || 0, s: cs.scale === 'none' ? 1 : parseFloat(cs.scale) };
  };
  const stop = () => plane.getAnimations().forEach((a) => a.cancel());
  // write the end state into inline style first, then transition from the current frame to it; the animation does not stay on the element
  const go = (nx, ny, ns = s) => {
    const from = shown();
    stop();
    x = nx; y = ny; s = ns;
    write();
    if (reduced()) return;
    plane.animate([{ translate: `${from.x}px ${from.y}px`, scale: String(from.s) }, { translate: `${x}px ${y}px`, scale: String(s) }], { duration: feel.glide.duration, easing: feel.glide.easing });
  };
  const soft = (v, limit) => (v < -limit ? -limit - rubber(-limit - v, 60) : v > limit ? limit + rubber(v - limit, 60) : v);
  const clamp = (v, limit) => Math.max(-limit, Math.min(limit, v));
  box.querySelector('.pan-focus').addEventListener('click', () => go(-48, -14, 1.14));
  box.querySelector('.pan-reset').addEventListener('click', () => go(0, 0, 1));
  vp.addEventListener('pointerdown', (e) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    const now = shown();
    stop();
    x = now.x; y = now.y; s = now.s;
    write();
    grab = { id: e.pointerId, px: e.clientX - x, py: e.clientY - y };
    samples = [{ t: e.timeStamp, x: e.clientX, y: e.clientY }];
    try { vp.setPointerCapture(e.pointerId); } catch { /* pointer already lifted */ }
  });
  vp.addEventListener('pointermove', (e) => {
    if (!grab || e.pointerId !== grab.id) return;
    x = soft(e.clientX - grab.px, LIMIT.x);
    y = soft(e.clientY - grab.py, LIMIT.y);
    write();
    samples.push({ t: e.timeStamp, x: e.clientX, y: e.clientY });
    while (samples.length > 2 && e.timeStamp - samples[0].t > 100) samples.shift();
  });
  ['pointerup', 'pointercancel'].forEach((type) => vp.addEventListener(type, (e) => {
    if (!grab || e.pointerId !== grab.id) return;
    grab = null;
    const first = samples[0], last = samples[samples.length - 1], dt = last.t - first.t;
    const moving = dt > 0 && e.timeStamp - last.t < 80; // after stopping, releasing carries no velocity
    const vx = moving ? (last.x - first.x) / dt : 0, vy = moving ? (last.y - first.y) / dt : 0;
    go(clamp(x + vx * PROJECT, LIMIT.x), clamp(y + vy * PROJECT, LIMIT.y));
  }));
});
```

- **Common mistakes**: no soft bounds and no "reset" button, so one drag throws all nodes off screen and they can never be found again; transitions not turned off during the drag, so the canvas lags as if stuck with rubber; stopping dead on release with no glide along the gesture; leaving the focus animation on the element at its last frame so it never moves however it is dragged afterwards.
- **Reduced motion**: keep follow-the-hand dragging; release, focus and reset all switch directly to the target position and scale, with no glide or zoom.
- **Check**: `--action "click:.pan-focus" --action "click:.pan-reset"`. In the frames the canvas plane carries the grid nodes smoothly toward the upper left and zooms to 114%, and after Reset returns to `(0, 0)` without overshoot. Confirm by hand: it can still be dragged after focus; dragging past the bounds gets heavier; a quick flick glides a bit further before settling.
