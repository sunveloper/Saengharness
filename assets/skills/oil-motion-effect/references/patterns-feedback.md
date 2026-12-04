# Feedback motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Press](#press)
- [Toggle](#toggle)
- [Checkbox](#checkbox)
- [Copy success](#copy-success)
- [Like and favorite](#like-and-favorite)
- [Submitting button](#submitting-button)
- [Input error](#input-error)
- [Drag pick-up](#drag-pick-up)
- [Long-press progress](#long-press-progress)

## Press

- **Purpose**: feedback. Tells the user at once that the touch point caught the action.
- **Feel**: press with `--ease-out` 100ms; spring back on release with `snap`.
- **How**: shrink to `0.97` the instant of press (`0.985` for large cards, `0.95` for small icon buttons), no delay. On release spring back to `1` with `--spring-snap`. Hover only changes brightness or lifts `2px`; it cannot replace press feedback.
- **Code**:

```html
<button class="btn-press" type="button">Save changes</button>
```

```css
.btn-press { padding: 10px 18px; border: 0; border-radius: 10px; background: #18181b; color: #fff; font: inherit; cursor: pointer; scale: 1; translate: 0 0; transition: scale var(--spring-snap-duration) var(--spring-snap), translate 180ms var(--ease-out), background-color 160ms var(--ease-out); }
.btn-press:hover { translate: 0 -2px; background: #27272a; }
.btn-press:active { scale: 0.97; translate: 0 0; transition: scale 100ms var(--ease-out), translate 100ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .btn-press, .btn-press:hover, .btn-press:active { scale: 1; translate: 0 0; transition: background-color 120ms var(--ease-out); } }
```

```js
import { press } from "./motion-kit.js";

document.querySelectorAll('.btn-press').forEach((btn) => press(btn, { scale: 0.97 }));
```

- **Common mistakes**: only `:hover`, no `:active`; shrinking below `0.85` looks collapsed; press and release share `300ms ease`, so a light tap is released before the shrink lands.
- **Reduced motion**: drop scale and translate, keep only the darker background on press.
- **Check**: `--action "click:.btn-press"`. In the frames it shrinks within the first two frames and springs crisply back on release, no wobble.
- **Reference**: constraints on instant press response in [Apple HIG Motion](https://developer.apple.com/design/human-interface-guidelines/motion) and [animations.dev](https://animations.dev).

## Toggle

- **Purpose**: feedback and origin. The knob slides from one end to the other, marking the direction of the state switch.
- **Feel**: knob movement with `snap`; background with `--ease-out` 180ms.
- **How**: use a `transition`, not keyframes, so rapid clicks turn the knob back from midway. On press the knob widens a little horizontally (`scaleX(1.08)`), on release it slides `20px` to the other end.
- **Code**:

```html
<button class="switch" role="switch" aria-checked="false" aria-label="Autosave" type="button">
  <span class="switch-thumb"></span>
</button>
```

```css
.switch { position: relative; width: 48px; height: 28px; padding: 3px; border: 0; border-radius: 999px; background: #d4d4d8; cursor: pointer; transition: background-color 180ms var(--ease-out); }
.switch-thumb { display: block; width: 22px; height: 22px; border-radius: 50%; background: #fff; box-shadow: 0 1px 3px rgba(0,0,0,.18); transform-origin: center; translate: 0 0; scale: 1 1; transition: translate var(--spring-snap-duration) var(--spring-snap), scale 120ms var(--ease-out); }
.switch:active .switch-thumb { scale: 1.08 0.96; }
.switch[aria-checked="true"] { background: #18181b; }
.switch[aria-checked="true"] .switch-thumb { translate: 20px 0; }
@media (prefers-reduced-motion: reduce) { .switch-thumb { transition: none; } }
```

```js
document.querySelectorAll('.switch').forEach((btn) => {
  btn.addEventListener('click', () => {
    btn.setAttribute('aria-checked', btn.getAttribute('aria-checked') !== 'true');
  });
});
```

- **Common mistakes**: pushing the knob with `left` or `margin-left`; sliding with `@keyframes` so rapid clicks jump back to the start; over `400ms` feels sluggish.
- **Reduced motion**: the knob jumps to its new position; only the background transitions.
- **Check**: `--action "click:.switch" --action "spam:.switch"`. In the frames the knob slides continuously into place; on rapid clicks it turns back smoothly midway, no replay.

## Checkbox

- **Purpose**: feedback. Draws the check mark in stroke order to confirm the item is done.
- **Feel**: box scale with `snap`; check stroke with `--ease-out` 180ms.
- **How**: the instant it is checked the box shrinks to `0.94` and springs back to `1`, the background fills within `150ms`; the SVG check is drawn once left to right with `stroke-dasharray` and `stroke-dashoffset`, starting `40ms` later. On uncheck fade out in `120ms` directly; never erase the stroke backward.
- **Code**:

```html
<button class="check-item" role="checkbox" aria-checked="false" type="button">
  <span class="check-box"><svg viewBox="0 0 16 16"><path d="M3.5 8.3 6.6 11.4 12.6 4.8"/></svg></span>
  <span>Sync to cloud</span>
</button>
```

```css
.check-item { display: inline-flex; align-items: center; gap: 10px; border: 0; background: none; font: inherit; cursor: pointer; }
.check-box { display: grid; place-items: center; width: 20px; height: 20px; border-radius: 6px; border: 1.5px solid #a1a1aa; background: #fff; scale: 1; transition: scale var(--spring-snap-duration) var(--spring-snap), background-color 150ms var(--ease-out), border-color 150ms var(--ease-out); }
.check-item:active .check-box { scale: 0.92; transition-duration: 90ms; }
.check-box svg { width: 14px; height: 14px; fill: none; stroke: #fff; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
.check-box path { stroke-dasharray: 16; stroke-dashoffset: 16; opacity: 0; transition: stroke-dashoffset 130ms var(--ease-exit), opacity 120ms var(--ease-exit); }
.check-item[aria-checked="true"] .check-box { background: #18181b; border-color: #18181b; }
.check-item[aria-checked="true"] .check-box path { stroke-dashoffset: 0; opacity: 1; transition: stroke-dashoffset 180ms 40ms var(--ease-out), opacity 80ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .check-box, .check-box path { transition: none; } }
```

```js
document.querySelectorAll('.check-item').forEach((el) => {
  el.addEventListener('click', () => el.setAttribute('aria-checked', el.getAttribute('aria-checked') !== 'true'));
});
```

- **Common mistakes**: the whole check pops out from `scale(0)`; unchecking also slowly plays `300ms` in reverse; check and background move separately, exposing one frame of white check on white.
- **Reduced motion**: background and check switch directly, no stroke animation.
- **Check**: `--action "click:.check-item"`. In the frames the background fills first, the check draws left to right, and the end has no extra jitter.

## Copy success

- **Purpose**: feedback. Turns an invisible clipboard write into a visible confirmation.
- **Feel**: icon switch with `snap`; press with `--ease-out` 100ms.
- **How**: the copy icon and check sit in the same spot. On click the copy icon shrinks to `0.85` and fades out (`120ms --ease-exit`), the check and "Copied" grow from `0.88` to `1` and fade in (`--spring-snap`). After `1500ms` it switches back to the original icon; clicking again meanwhile does not replay.
- **Code**:

```html
<button class="copy-btn" type="button" data-copied="false">
  <span class="copy-layer copy-idle">Copy link</span>
  <span class="copy-layer copy-done" aria-hidden="true">Copied</span>
</button>
```

```css
.copy-btn { position: relative; display: inline-grid; place-items: center; padding: 8px 14px; border: 1px solid #d4d4d8; border-radius: 8px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 160ms var(--ease-out); }
.copy-btn:active { scale: 0.96; }
.copy-layer { grid-area: 1 / 1; transition: opacity 120ms var(--ease-exit), scale 120ms var(--ease-exit), filter 120ms var(--ease-exit); }
.copy-done { opacity: 0; scale: 0.88; filter: blur(2px); color: #15803d; pointer-events: none; }
.copy-btn[data-copied="true"] .copy-idle { opacity: 0; scale: 0.88; filter: blur(2px); }
.copy-btn[data-copied="true"] .copy-done { opacity: 1; scale: 1; filter: blur(0); transition: opacity 180ms var(--ease-out), scale var(--spring-snap-duration) var(--spring-snap), filter 180ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .copy-layer, .copy-done { scale: 1; filter: none; transition: opacity 100ms var(--ease-out); } }
```

```js
document.querySelectorAll('.copy-btn').forEach((btn) => {
  let timer;
    btn.addEventListener('click', () => { if (btn.dataset.copied === 'true') return; btn.dataset.copied = 'true'; clearTimeout(timer); timer = setTimeout(() => { btn.dataset.copied = 'false'; }, 1500);
  });
});
```

- **Common mistakes**: text replaced abruptly so the button width jumps; a big toast at the top of the page on every click; a check spinning 360 degrees out of `scale(0)`.
- **Reduced motion**: keep only the opacity crossfade of the two labels, no scale or blur.
- **Check**: `--action "click:.copy-btn"`. In the frames the button frame width does not move, the old label folds and fades out, the new one appears clearly.
- **Reference**: the same-position icon micro-scale with slight blur in [Emil Kowalski's animation notes](https://emilkowal.ski/ui/7-practical-animation-tips).

## Like and favorite

- **Purpose**: feedback and brand. Gives an emotional gesture one light bounce.
- **Feel**: select with `pop`; deselect with `--ease-exit` 140ms.
- **How**: one of the few small things allowed a visible overshoot. When lit, the icon springs from `0.85` to `1` with `--spring-pop` (about 5% overshoot) and the number rolls up to the new value; when unlit, no bounce, back to the original color in `140ms`. The pop plays only from unselected to selected; rapid clicks do not stack fireworks.
- **Code**:

```html
<button class="like-btn" type="button" aria-pressed="false">
  <svg class="like-icon" viewBox="0 0 20 20"><path d="M10 16.8s-6-3.9-6-8.4a3.4 3.4 0 0 1 6-2.1 3.4 3.4 0 0 1 6 2.1c0 4.5-6 8.4-6 8.4Z"/></svg>
  <span class="like-count">24</span>
</button>
```

```css
.like-btn { display: inline-flex; align-items: center; gap: 6px; padding: 7px 12px; border: 1px solid #e4e4e7; border-radius: 999px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 160ms var(--ease-out), background-color 160ms var(--ease-out); }
.like-btn:active { scale: 0.95; }
.like-icon { width: 18px; height: 18px; fill: transparent; stroke: #52525b; stroke-width: 1.6; scale: 1; transition: scale 140ms var(--ease-exit), fill 140ms var(--ease-out), stroke 140ms var(--ease-out); }
.like-btn:active .like-icon { scale: 0.85; }
.like-btn[aria-pressed="true"] { border-color: #fecdd3; background: #fff1f2; }
.like-btn[aria-pressed="true"] .like-icon { fill: #e11d48; stroke: #e11d48; scale: 1; transition: scale var(--spring-pop-duration) var(--spring-pop), fill 140ms var(--ease-out), stroke 140ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .like-btn, .like-icon { scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.like-btn').forEach((btn) => {
  const count = btn.querySelector('.like-count');
    btn.addEventListener('click', () => { const next = btn.getAttribute('aria-pressed') !== 'true'; btn.setAttribute('aria-pressed', next); count.textContent = Number(count.textContent) + (next ? 1 : -1);
  });
});
```

- **Common mistakes**: the heart grows beyond `1.5×` and pushes nearby text aside; unliking bounces too; a long keyframe animation leaves a quick unlike stuck midair.
- **Reduced motion**: color and number switch at once, no elastic scale.
- **Check**: `--action "click:.like-btn"`. In the frames the heart shrinks slightly with the press, gives one light bounce and settles; the frame and number do not wobble.

## Submitting button

- **Purpose**: feedback and origin. Relays the action button into a waiting state in place and blocks duplicate submits.
- **Feel**: label and indicator switch with `snap`; the spinner rotates only while waiting.
- **How**: the button keeps its width (stack the states with `inline-grid`, no collapse); on click the original text moves up `6px` and fades out (`130ms --ease-exit`), the loading indicator moves in from below (`--spring-snap`). On completion switch straight to the success state. Never run a hidden infinite spin in the background otherwise.
- **Code**:

```html
<button class="submit-btn" type="button" data-state="idle">
  <span class="submit-slot submit-idle">Place order</span> <span class="submit-slot submit-busy" aria-hidden="true"><i class="spinner"></i>Processing</span> <span class="submit-slot submit-ok" aria-hidden="true">Done</span>
</button>
```

```css
.submit-btn { display: inline-grid; place-items: center; padding: 10px 20px; border: 0; border-radius: 10px; background: #18181b; color: #fff; font: inherit; cursor: pointer; overflow: hidden; transition: scale 100ms var(--ease-out), background-color 180ms var(--ease-out); }
.submit-btn:active { scale: 0.97; }
.submit-slot { grid-area: 1 / 1; display: inline-flex; align-items: center; gap: 8px; opacity: 0; translate: 0 8px; pointer-events: none; transition: opacity 130ms var(--ease-exit), translate 130ms var(--ease-exit); }
.submit-btn[data-state="idle"] .submit-idle, .submit-btn[data-state="busy"] .submit-busy, .submit-btn[data-state="ok"] .submit-ok { opacity: 1; translate: 0 0; transition: opacity 180ms var(--ease-out), translate var(--spring-snap-duration) var(--spring-snap); }
.submit-btn[data-state="busy"] .submit-idle, .submit-btn[data-state="ok"] .submit-busy { translate: 0 -8px; }
.spinner { width: 14px; height: 14px; border: 2px solid rgba(255,255,255,.3); border-top-color: #fff; border-radius: 50%; }
.submit-btn[data-state="busy"] .spinner { animation: spin 650ms linear infinite; }
@keyframes spin { to { rotate: 360deg; } }
@media (prefers-reduced-motion: reduce) { .submit-slot { translate: 0 0; transition: opacity 100ms var(--ease-out); } .submit-btn[data-state="busy"] .spinner { animation: none; border-color: #fff; } }
```

```js
document.querySelectorAll('.submit-btn').forEach((btn) => {
  const busy = btn.querySelector('.submit-busy');
  btn.addEventListener('click', () => { if (btn.dataset.state !== 'idle') return; btn.dataset.state = 'busy'; busy.addEventListener('transitionend', () => { btn.dataset.state = 'ok'; }, { once: true }); });
});
```

- **Common mistakes**: the button width changes with each label; a hidden `.spinner` spins `infinite` from page load; old and new text fly in opposite directions.
- **Reduced motion**: the three labels only fade in place; the spinner stays still.
- **Check**: `--action "click:.submit-btn"`. In the frames the old text retreats upward and the new state fills in from below, same direction, button size unchanged.

## Input error

- **Purpose**: feedback and guidance. Clearly rejects invalid input and leads the eye to the error message.
- **Feel**: horizontal input shake `260ms --ease-out`; error message slides out with `snap`.
- **How**: the input shakes left and right 2 round trips, max amplitude `6px`, decaying each time (`-6px → 5px → -3px → 0`), with the border turning red; the error text below fades in from `-4px` `40ms` later. When triggered again, reset before shaking, and remove the red border as soon as the user types the first character.
- **Code**:

```html
<div class="field-err" data-invalid="false">
  <div class="field-row"> <input class="field-input" type="text" value="wrong@" aria-label="Email"> <button class="field-verify" type="button">Verify</button> </div> <p class="field-msg">Enter a full email address including the domain</p>
</div>
```

```css
.field-row { display: flex; gap: 8px; }
.field-input { padding: 8px 12px; border: 1.5px solid #d4d4d8; border-radius: 8px; font: inherit; transition: border-color 150ms var(--ease-out), box-shadow 150ms var(--ease-out); }
.field-verify { padding: 8px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.field-verify:active { scale: 0.96; }
.field-msg { margin: 6px 0 0; font-size: 13px; color: #dc2626; opacity: 0; }
.field-err[data-invalid="true"] .field-input { border-color: #dc2626; box-shadow: 0 0 0 3px rgba(220,38,38,.12); }
```

```js
import { enter, play } from "./motion-kit.js";

document.querySelectorAll('.field-err').forEach((box) => {
  const input = box.querySelector('.field-input');
  const msg = box.querySelector('.field-msg');
  box.querySelector('.field-verify').addEventListener('click', () => {
    box.dataset.invalid = 'true';
    play(input, [
      { translate: '0 0' },
      { translate: '-6px 0', offset: 0.2 },
      { translate: '5px 0', offset: 0.45 },
      { translate: '-3px 0', offset: 0.7 },
      { translate: '0 0' },
    ], { feel: 'out', duration: 260 });
    enter(msg, { from: 'down', distance: 4, feel: 'snap', delay: 40 });
  });
});
```

- **Common mistakes**: swinging over `16px` for more than half a second; the whole form shaking; error text suddenly expanding the layout and pushing the button below.
- **Reduced motion**: no shake, only the red border and the error reason fading in.
- **Check**: `--action "click:.field-verify"`. In the frames the input shakes briefly and settles at once, with the message appearing right after.

## Drag pick-up

- **Purpose**: feedback. Lifts the dragged item one layer above the plane, separating it from the still list below.
- **Feel**: pick up and drop both with `snap`; while following, write the offset directly.
- **How**: the instant of press the card grows to `1.02` with a deeper shadow, showing it is in hand; during the drag the offset follows the finger directly with no easing on the follow coordinates; on release it lands with `snap`, and once settled shrinks back to `1` and drops the shadow. Movement is handed to `drag()` (written to `translate`); lifting only animates `scale` and shadow, so the two never interfere. On keyboard, Space picks up and pressing again drops.
- **Code**:

```html
<button class="drag-card" type="button" data-lifted="false">
  <span>Drag to sort: quarterly roadmap</span>
</button>
```

```css
.drag-card { display: flex; align-items: center; justify-content: space-between; width: 240px; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; font: inherit; cursor: grab; scale: 1; user-select: none; box-shadow: 0 1px 2px rgba(0,0,0,.06); transition: scale var(--spring-snap-duration) var(--spring-snap), box-shadow 180ms var(--ease-out), border-color 180ms var(--ease-out); }
.drag-card[data-lifted="true"] { cursor: grabbing; scale: 1.02; border-color: #a1a1aa; box-shadow: 0 10px 24px rgba(0,0,0,.14); }
@media (prefers-reduced-motion: reduce) { .drag-card, .drag-card[data-lifted="true"] { scale: 1; } }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.drag-card').forEach((card) => {
  const lift = (on) => { card.dataset.lifted = on; };
  // The sample has a single card that drops back to its place; in a real list replace snaps with the slot positions
  drag(card, { axis: 'y', min: -48, max: 48, snaps: [0], feel: 'snap', onSettle: () => lift(false) });
  card.addEventListener('pointerdown', () => lift(true));
  card.addEventListener('click', (e) => { if (e.detail === 0) lift(card.dataset.lifted !== 'true'); }); // keyboard Space, Enter
});
```

- **Common mistakes**: growing to `1.1×` and tilting 8 degrees on pick-up; a `300ms` transition on the following `translate` too, so the card trails behind the mouse as if on a rubber band; a lifted style toggled only by click, while the card cannot actually be dragged.
- **Reduced motion**: no growth, only a deeper border and shadow marking it picked up; following the finger stays, and release drops it straight into place.
- **Check**: `--action "click:.drag-card"`. In the frames the card lifts slightly on press with a clear shadow and drops crisply back to the plane on release. Drag once by hand to confirm the card sticks to the pointer with no trail.
- **Reference**: conventions for pick-up elevation and shadow layers in [Material 3 Dragged state](https://m3.material.io/Foundations/interaction/states/state-layers).

## Long-press progress

- **Purpose**: feedback and guidance. A progress that fills a full round blocks accidental touches and tells the user how long to hold.
- **Feel**: fill on press `450ms --ease-out`; rollback on early release `140ms --ease-exit`; completion confirmation with `snap`.
- **How**: advance a bottom fill layer or SVG ring left to right (`scale` horizontally from `0` to `1`, `transform-origin: left`), with the whole button shrinking slightly to `0.98`. Timing starts on press and counts only after a full `450ms`; releasing early, the pointer leaving the button or losing focus cancels at once, and the bar returns to `0` in a quick `140ms` so the user clearly sees it was cancelled. When full, the label switches at once to "Reset". Holding Space or Enter on the keyboard times the same way. Completion is decided by the timer, not the bar's transition end event: with "reduce motion" on the bar has no transition, so the event never comes.
- **Code**:

```html
<button class="hold-btn" type="button" data-done="false">
  <span class="hold-fill" aria-hidden="true"></span>
  <span class="hold-text">Hold to reset</span>
</button>
```

```css
.hold-btn { position: relative; overflow: hidden; padding: 10px 18px; border: 1px solid #fecaca; border-radius: 10px; background: #fff1f2; color: #be123c; font: inherit; cursor: pointer; scale: 1; user-select: none; -webkit-touch-callout: none; transition: scale 120ms var(--ease-out), background-color 160ms var(--ease-out), color 160ms var(--ease-out); }
.hold-fill { position: absolute; inset: 0; background: #fda4af; opacity: 0.45; transform-origin: left center; scale: 0 1; transition: scale 140ms var(--ease-exit), opacity 140ms var(--ease-exit); }
.hold-text { position: relative; z-index: 1; }
.hold-btn[data-holding="true"] { scale: 0.98; }
.hold-btn[data-holding="true"] .hold-fill { scale: 1 1; transition: scale 450ms var(--ease-out); }
.hold-btn[data-done="true"] { background: #be123c; border-color: #be123c; color: #fff; scale: 1; }
.hold-btn[data-done="true"] .hold-fill { opacity: 0; }
@media (prefers-reduced-motion: reduce) { .hold-btn, .hold-btn[data-holding="true"] { scale: 1; } .hold-fill { scale: 1 1; opacity: 0; transition: opacity 150ms var(--ease-out); } .hold-btn[data-holding="true"] .hold-fill { opacity: 0.45; } }
```

```js
document.querySelectorAll('.hold-btn').forEach((btn) => {
  const text = btn.querySelector('.hold-text');
  const HOLD = 450;
  let timer = 0;
  const start = () => {
    if (btn.dataset.done === 'true' || btn.dataset.holding === 'true') return;
    btn.dataset.holding = 'true';
    timer = setTimeout(() => {
      btn.dataset.holding = 'false';
      btn.dataset.done = 'true';
      text.textContent = 'Reset';
      navigator.vibrate?.(10);
    }, HOLD);
  };
  const cancel = () => { clearTimeout(timer); btn.dataset.holding = 'false'; };
  btn.addEventListener('pointerdown', (e) => { if (e.pointerType !== 'mouse' || e.button === 0) start(); });
  ['pointerup', 'pointerleave', 'pointercancel', 'blur'].forEach((type) => btn.addEventListener(type, cancel));
  btn.addEventListener('keydown', (e) => { if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) start(); });
  btn.addEventListener('keyup', (e) => { if (e.key === ' ' || e.key === 'Enter') cancel(); });
});
```

- **Common mistakes**: no visual progress while holding, then a sudden dialog at full time; on early release the bar slowly rolls back over `500ms`; re-laying out with `width` every frame; a light tap fills and executes on its own, not blocking accidental touches at all.
- **Reduced motion**: no horizontal progress; the background darkens while held and switches straight to the done state when full.
- **Check**: `--action "click:.hold-btn"` (the checker's click holds briefly, long enough to fill). In the frames the progress color spreads left to right, then switches to the dark red done state. Confirm by hand: a light tap does not execute; releasing halfway rolls the bar back quickly.
