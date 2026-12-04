# Ambience and background motion

Main entry: [patterns.md](patterns.md).

## Contents

- [When to use / when not to](#when-to-use--when-not-to)
- [Restrained fluid gradient background](#restrained-fluid-gradient-background)
- [Grain texture](#grain-texture)
- [Aurora bands](#aurora-bands)
- [Gyroscope tilt parallax](#gyroscope-tilt-parallax)

## When to use / when not to

- **When to use**: brand site first screens, campaign hero images, the focus stage of music or meditation apps, annual report covers: when a very slow, low-contrast breathing of the base color or a slight spatial tilt is needed to set off material and mood.
- **When not to**: never on long-form reading pages, data back offices, dense tables, form entry pages, settings pages or code editors; never lay moving gradients or noise under body paragraphs.
- **Performance limits (every card must keep them)**:
  1. **At most one per screen**: run at most 1 background or ambient motion per viewport; never stack fluid, aurora and floating particles (avoids `idle-loops`).
  2. **Pause off screen**: must listen to `IntersectionObserver` and `document.hidden` (`visibilitychange`), pausing the animation loop or setting `animation-play-state: paused` at once when scrolled out of view or the tab is backgrounded.
  3. **Degrade on low-end devices**: when `navigator.hardwareConcurrency <= 4`, `navigator.deviceMemory <= 4` or frame time stays above `24ms`, stop at the static first-frame gradient, no live blur or high-frequency repaint.
  4. **Still under reduced motion**: with `prefers-reduced-motion: reduce` on, all fluid, noise, light bands and gyroscope offsets stay still, keeping only static colors and textures.

## Restrained fluid gradient background

- **Purpose**: brand. Two low-saturation color blobs drift very slowly out of step on the first-screen backdrop, blending like wet watercolor at the bottom of the canvas without stealing from foreground text.
- **Feel**: slow sinusoidal drift with a `14–20s` cycle (or `flow` pushing to a new color temperature when woken by interaction), travel at most `12%` of the container.
- **How**: stack two large rounded radial-gradient blobs on a dark or warm paper base, animating only `translate3d` and a slight `scale(1 → 1.06)`; never change the `filter: blur()` radius per frame (composite the blur once on a static layer). **Performance limit**: at most one fluid background per screen; pause `requestAnimationFrame` with `IntersectionObserver` when off screen; low-end devices such as `navigator.hardwareConcurrency <= 4` fall back to a static two-color `radial-gradient`.
- **Code**:

```html
<div class="ambient-fluid" data-running="false">
  <div class="af-stage">
    <span class="af-blob b1" aria-hidden="true"></span>
    <span class="af-blob b2" aria-hidden="true"></span>
    <div class="af-copy">
      <strong>Dusk watercolor backdrop</strong>
      <span>Stops off screen · static fallback on low-end devices</span>
    </div>
  </div>
  <button class="af-toggle" type="button">Wake / pause fluid drift</button>
</div>
```

```css
.ambient-fluid { width: 300px; }
.af-stage { position: relative; height: 132px; margin-bottom: 10px; padding: 16px; border-radius: 14px; background: #18221e; color: #faf8f1; overflow: hidden; display: flex; align-items: flex-end; }
.af-blob { position: absolute; width: 170px; height: 170px; border-radius: 50%; pointer-events: none; opacity: 0.55; will-change: transform; }
.af-blob.b1 { left: -30px; top: -40px; background: radial-gradient(circle, #3e5a4b 0%, transparent 70%); }
.af-blob.b2 { right: -30px; bottom: -50px; background: radial-gradient(circle, #8d7456 0%, transparent 70%); }
.af-copy { position: relative; z-index: 1; display: grid; gap: 2px; }
.af-copy strong { font-size: 14px; }
.af-copy span { font-size: 11.5px; color: #c9d3c8; }
.af-toggle { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.af-toggle:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .af-blob { transform: none !important; } }
```

```js
import { play, reduced } from "./motion-kit.js";

document.querySelectorAll('.ambient-fluid').forEach((box) => {
  const b1 = box.querySelector('.b1'), b2 = box.querySelector('.b2');
  const lowEnd = (navigator.hardwareConcurrency && navigator.hardwareConcurrency <= 4) || (navigator.deviceMemory && navigator.deviceMemory <= 4);

  function pulse() {
    if (reduced() || lowEnd) return;
    const next = box.dataset.running !== 'true';
    box.dataset.running = next;
    play(b1, [
      { translate: '0 0', scale: '1' },
      { translate: next ? '22px 14px' : '0 0', scale: next ? '1.06' : '1' },
    ], { feel: 'flow' });
    play(b2, [
      { translate: '0 0', scale: '1' },
      { translate: next ? '-18px -12px' : '0 0', scale: next ? '1.05' : '1' },
    ], { feel: 'flow' });
  }

  const io = new IntersectionObserver((entries) => {
    entries.forEach((e) => {
      if (!e.isIntersecting) box.getAnimations({ subtree: true }).forEach((a) => a.pause());
    });
  });
  io.observe(box);
  box.querySelector('.af-toggle').addEventListener('click', pulse);
});
```

- **Common mistakes**: five or six saturated neon orbs bouncing around behind every 2 seconds; animating `filter: blur(40px → 80px)` in `@keyframes` until the laptop fan maxes out; scrolled to the third screen and the first-screen background still saturates the GPU in the background.
- **Reduced motion**: the fluid blobs stay completely still in their initial composition, no translate or scale.
- **Check**: `--action "click:.af-toggle"`. In the frames the two soft base colors drift slowly past each other, and foreground text contrast stays clear and stable throughout.

## Grain texture

- **Purpose**: brand. Lays a very faint film or paper grain over a dark canvas or paper background, removing the plastic banding of digital gradients.
- **Feel**: static by default, or a single `180ms` micro phase shift on interaction; no high-frequency snow flicker.
- **How**: render an inline SVG `<feTurbulence type="fractalNoise" baseFrequency="0.8" numOctaves="2"/>` into a fixed background pattern, `opacity` strictly within `0.04–0.07`, `pointer-events: none`. **Performance limit**: at most one grain overlay per screen; never recompute the `seed` attribute of `<feTurbulence>` per frame (a CPU killer); if film breathing is needed, only step-translate a pre-rendered large layer with `steps(2)`, pausing at once via `IntersectionObserver` off screen and keeping a static texture on low-end devices.
- **Code**:

```html
<div class="ambient-grain" data-shift="false">
  <div class="ag-stage">
    <span class="ag-noise" aria-hidden="true"></span>
    <div class="ag-copy">
      <strong>Linen grain paper</strong>
      <span>Opacity 0.06 · removes digital gradient banding</span>
    </div>
  </div>
  <button class="ag-btn" type="button">Switch light source and grain phase</button>
</div>
```

```css
.ambient-grain { width: 300px; }
.ag-stage { position: relative; height: 124px; margin-bottom: 10px; padding: 16px; border-radius: 14px; background: linear-gradient(135deg, #2b3530, #19201c); color: #faf8f1; overflow: hidden; display: flex; align-items: flex-end; transition: background-color 240ms var(--ease-out); }
.ag-noise { position: absolute; inset: -16px; pointer-events: none; opacity: 0.07; background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='120'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.82' numOctaves='2' stitchTiles='stitch'/%3E%3C/filter%3E%3Crect width='120' height='120' filter='url(%23n)'/%3E%3C/svg%3E"); translate: 0 0; transition: translate var(--spring-flow-duration) var(--spring-flow), opacity 220ms var(--ease-out); }
.ambient-grain[data-shift="true"] .ag-noise { translate: 10px -8px; opacity: 0.1; }
.ag-copy { position: relative; z-index: 1; display: grid; gap: 2px; }
.ag-copy strong { font-size: 14px; }
.ag-copy span { font-size: 11.5px; color: #c9d3c8; }
.ag-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ag-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .ag-noise, .ambient-grain[data-shift="true"] .ag-noise { translate: 0 0; transition: none; } }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.ambient-grain').forEach((box) => {
  const lowEnd = (navigator.hardwareConcurrency && navigator.hardwareConcurrency <= 4);
  const io = new IntersectionObserver((entries) => {
    entries.forEach((e) => { if (!e.isIntersecting) box.dataset.shift = 'false'; });
  });
  io.observe(box);
  box.querySelector('.ag-btn').addEventListener('click', () => {
    if (reduced() || lowEnd) return;
    box.dataset.shift = box.dataset.shift !== 'true';
  });
});
```

- **Common mistakes**: noise opacity above `0.25` makes the page look like old TV snow; changing the SVG `<feTurbulence seed>` per frame with `requestAnimationFrame` freezes the main thread.
- **Reduced motion**: the grain layer stays static in a fixed position, no phase shift.
- **Check**: `--action "click:.ag-btn"`. In the frames the paper grain is fine and restrained, shifting slightly with the light on switch, no flicker, no interference with reading.

## Aurora bands

- **Purpose**: brand and guidance. A soft arched band of light sweeps across a dark first screen or launch page header, gently leading the eye to the core headline.
- **Feel**: band stretch and angle adjustments use `flow`.
- **How**: use one diagonal elliptical gradient band (`scaleY: 0.45`, rotated `-12deg`), doing a slow horizontal stretch and tilt adjustment (`translate: -14px 0 → 14px -4px`) only on first entry or when the user switches theme chapters. **Performance limit**: at most one aurora band per screen; pause the animation and release `will-change` via `IntersectionObserver` off screen; low-end devices (`hardwareConcurrency <= 4`) degrade to a static diagonal gradient with no continuous transforms.
- **Code**:

```html
<div class="ambient-aurora" data-lit="false">
  <div class="aa-stage">
    <span class="aa-ribbon" aria-hidden="true"></span>
    <div class="aa-copy">
      <strong>Northern night sky aurora</strong>
      <span>One controlled beam · sleeps off screen</span>
    </div>
  </div>
  <button class="aa-btn" type="button">Sweep the aurora band</button>
</div>
```

```css
.ambient-aurora { width: 300px; }
.aa-stage { position: relative; height: 132px; margin-bottom: 10px; padding: 16px; border-radius: 14px; background: #111715; color: #f4f7f5; overflow: hidden; display: flex; align-items: flex-end; }
.aa-ribbon { position: absolute; left: -20%; right: -20%; top: 10px; height: 68px; border-radius: 50%; pointer-events: none; background: linear-gradient(90deg, rgba(62,90,75,0) 0%, rgba(95,158,126,.45) 45%, rgba(200,169,126,.35) 75%, rgba(62,90,75,0) 100%); filter: blur(12px); transform: rotate(-10deg) translate3d(-16px, 0, 0) scaleY(0.85); transition: transform var(--spring-flow-duration) var(--spring-flow), opacity 260ms var(--ease-out); opacity: 0.68; }
.ambient-aurora[data-lit="true"] .aa-ribbon { transform: rotate(-5deg) translate3d(18px, -6px, 0) scaleY(1.08); opacity: 0.95; }
.aa-copy { position: relative; z-index: 1; display: grid; gap: 2px; }
.aa-copy strong { font-size: 14px; }
.aa-copy span { font-size: 11.5px; color: #a3b1a8; }
.aa-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.aa-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .aa-ribbon, .ambient-aurora[data-lit="true"] .aa-ribbon { transform: rotate(-10deg); transition: opacity 150ms var(--ease-out); } }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.ambient-aurora').forEach((box) => {
  const ribbon = box.querySelector('.aa-ribbon');
  const lowEnd = (navigator.hardwareConcurrency && navigator.hardwareConcurrency <= 4);
  const io = new IntersectionObserver((entries) => {
    entries.forEach((e) => { ribbon.style.willChange = e.isIntersecting ? 'transform' : 'auto'; });
  });
  io.observe(box);
  box.querySelector('.aa-btn').addEventListener('click', () => {
    if (lowEnd || reduced()) { box.dataset.lit = box.dataset.lit !== 'true'; return; }
    box.dataset.lit = box.dataset.lit !== 'true';
  });
});
```

- **Common mistakes**: three or four saturated red, purple, blue and green bands spinning fast like a disco ball; bands laid right over body paragraphs so the text is unreadable.
- **Reduced motion**: the band stays still at `-10deg`, no tilt or translation.
- **Check**: `--action "click:.aa-btn"`. In the frames the band stretches and tilts softly above the dark background, foreground text clear and stable.

## Gyroscope tilt parallax

- **Purpose**: brand and feedback. When the phone tilts slightly (or the desktop pointer moves), the card's foreground badge and background light shift a few pixels in depth, like holding a physical collectible card with thickness.
- **Feel**: smooth with exponential damping (or `flow`) when following the finger or device tilt; reset with `glide`. Max offset strictly within `±8px`, tilt within `±3.5deg`.
- **How**:
  1. **iOS permission request and desktop pointer fallback**: on iOS 13+ `DeviceOrientationEvent.requestPermission()` must be called inside the synchronous callback of a user click; once granted listen to `deviceorientation` (take `gamma` roll and `beta` pitch, clamp to `±20°` and map to `±8px`); on desktops without a gyroscope or without permission, use `pointermove` on the container instead.
  2. **Performance limits and reduced motion**: at most one gyroscope parallax card per screen; unbind or pause updates via `IntersectionObserver` as soon as the card scrolls out of view; low-end devices (`hardwareConcurrency <= 4`) degrade to a static flat card; with "reduce motion" on lock it completely still at `0px / 0deg`.
- **Code**:

```html
<div class="gyro-card" data-tilted="false">
  <div class="gc-stage">
    <span class="gc-bg" aria-hidden="true"></span>
    <div class="gc-fg">
      <small>Physical depth parallax</small>
      <strong>Celadon medal · 07</strong>
    </div>
  </div>
  <button class="gc-btn" type="button">Enable gyroscope / simulate tilt</button>
</div>
```

```css
.gyro-card { width: 300px; }
.gc-stage { position: relative; height: 132px; margin-bottom: 10px; padding: 16px; border: 1px solid #d4d4d8; border-radius: 14px; background: #1f2a24; color: #faf8f1; overflow: hidden; display: flex; align-items: flex-end; }
.gc-bg { position: absolute; inset: -12px; border-radius: 16px; background: radial-gradient(circle at 65% 35%, rgba(200,169,126,.35), rgba(62,90,75,.2) 55%, transparent 75%); translate: var(--bx, 0px) var(--by, 0px); transition: translate var(--spring-glide-duration) var(--spring-glide); pointer-events: none; }
.gc-fg { position: relative; z-index: 1; display: grid; gap: 2px; translate: var(--fx, 0px) var(--fy, 0px); transition: translate var(--spring-glide-duration) var(--spring-glide); }
.gc-fg small { font-size: 11px; color: #a3b1a8; }
.gc-fg strong { font-size: 15px; }
.gyro-card[data-tilted="true"] .gc-bg { --bx: -5px; --by: -3px; }
.gyro-card[data-tilted="true"] .gc-fg { --fx: 7px; --fy: 4px; }
.gc-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.gc-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .gc-bg, .gc-fg, .gyro-card[data-tilted="true"] .gc-bg, .gyro-card[data-tilted="true"] .gc-fg { translate: 0 0 !important; transition: none; } }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.gyro-card').forEach((card) => {
  const stage = card.querySelector('.gc-stage');
  const bg = card.querySelector('.gc-bg'), fg = card.querySelector('.gc-fg');
  const lowEnd = (navigator.hardwareConcurrency && navigator.hardwareConcurrency <= 4);
  let active = true;

  const applyShift = (nx, ny) => {
    if (!active || lowEnd || reduced()) return;
    bg.style.setProperty('--bx', `${(-nx * 5).toFixed(1)}px`);
    bg.style.setProperty('--by', `${(-ny * 4).toFixed(1)}px`);
    fg.style.setProperty('--fx', `${(nx * 7).toFixed(1)}px`);
    fg.style.setProperty('--fy', `${(ny * 5).toFixed(1)}px`);
  };

  stage.addEventListener('pointermove', (e) => {
    const r = stage.getBoundingClientRect();
    const nx = ((e.clientX - r.left) / r.width - 0.5) * 2;
    const ny = ((e.clientY - r.top) / r.height - 0.5) * 2;
    applyShift(Math.max(-1, Math.min(1, nx)), Math.max(-1, Math.min(1, ny)));
  });
  stage.addEventListener('pointerleave', () => applyShift(0, 0));

  const io = new IntersectionObserver((entries) => {
    entries.forEach((e) => { active = e.isIntersecting; });
  });
  io.observe(card);

  card.querySelector('.gc-btn').addEventListener('click', async () => {
    if (reduced() || lowEnd) return;
    card.dataset.tilted = card.dataset.tilted !== 'true';
    if (typeof DeviceOrientationEvent !== 'undefined' && typeof DeviceOrientationEvent.requestPermission === 'function') {
      try {
        const state = await DeviceOrientationEvent.requestPermission();
        if (state === 'granted') {
          window.addEventListener('deviceorientation', (e) => {
            const nx = Math.max(-1, Math.min(1, (e.gamma || 0) / 20));
            const ny = Math.max(-1, Math.min(1, ((e.beta || 0) - 45) / 20));
            applyShift(nx, ny);
          }, { passive: true });
        }
      } catch { /* without permission the pointer fallback stays */ }
    }
  });
});
```

- **Common mistakes**: calling `DeviceOrientationEvent.requestPermission()` directly on `DOMContentLoaded`, silently rejected by iOS Safari because it is not a user gesture; not clamping `gamma/beta`, so the foreground text flies out of the card when the phone lies flat or flips.
- **Reduced motion**: no gyroscope request, no response to pointer movement; foreground and background stay statically aligned at `0 0`.
- **Check**: `--action "click:.gc-btn" --action "hover:.gc-stage" --action "unhover"`. In the frames the foreground title and background light spot shift slightly in opposite directions for a soft depth, returning smoothly to center when the pointer leaves.
