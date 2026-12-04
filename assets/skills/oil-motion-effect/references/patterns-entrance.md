# Entrance motion

Main entry: [patterns.md](patterns.md).

## Contents

- [First-screen choreography](#first-screen-choreography)
- [Text line by line](#text-line-by-line)
- [Image reveal](#image-reveal)
- [Skeleton to content](#skeleton-to-content)
- [Empty states](#empty-states)

## First-screen choreography

- **Purpose**: guidance. The hero sets the tone first, the first layer of actions follows right after; never a long queue of a dozen blocks.
- **Feel**: headline and key visual with `flow` (or `420ms --ease-out`); secondary actions follow `60ms` later.
- **How**: split the first screen into at most three beats: hero (`0ms`), subtext (`60ms`), primary button (`120ms`), total within `600ms` (limit `800ms`). Travel only `8–12px` with `0 → 1` opacity. Record it in `sessionStorage` or a state flag so client-side route round trips and re-renders do not replay it.
- **Code**:

```html
<section class="hero-stage">
  <h2 class="hero-step">Ship interface motion faster</h2>
  <p class="hero-step">Replace stiff default easing first, then check every echo frame by frame.</p>
  <div class="hero-step"><button class="hero-btn" type="button">Replay first screen</button></div>
</section>
```

```css
.hero-stage { padding: 18px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.hero-step { margin: 0 0 10px; }
.hero-btn { padding: 8px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.hero-btn:active { scale: 0.97; }
```

```js
import { stagger } from "./motion-kit.js";

document.querySelectorAll('.hero-stage').forEach((stage) => {
  const steps = stage.querySelectorAll('.hero-step');
  const run = () => stagger(steps, { gap: 60, distance: 10, feel: 'flow' });
  run();
  stage.querySelector('.hero-btn').addEventListener('click', run);
});
```

- **Common mistakes**: navbar, badges, headline, four stat cards and footer, a dozen elements queued at `150ms` intervals past 2 seconds; replaying on every return to the home page.
- **Reduced motion**: the first screen shows statically, no translate or fade-in.
- **Check**: `--action "click:.hero-btn"`. In the frames the headline rises first, subtext and button follow tightly, and everything is still within about half a second.

## Text line by line

- **Purpose**: guidance and brand. Big headlines surface line by line at reading pace, without breaking words apart.
- **Feel**: each line `380ms --ease-out`, lines staggered `60ms`.
- **How**: wrap by "line" or "phrase block", never split single characters into `<span>`s. Each line sits in an `overflow: hidden` line slot, the inner part rising from `translate: 0 14px; opacity: 0` into place, optionally with `blur(3px) → blur(0)` for softness. Keep full sentences readable continuously by screen readers and selectable whole with the mouse.
- **Code**:

```html
<div class="line-reveal">
  <div class="line-mask"><span class="line-unit" style="--line:0">Good motion lives in restraint</span></div> <div class="line-mask"><span class="line-unit" style="--line:1">short travel, clear origin, quick finish</span></div> <button class="line-replay" type="button">Replay text</button>
</div>
```

```css
.line-reveal { display: grid; gap: 6px; padding: 16px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.line-mask { overflow: hidden; line-height: 1.35; font-weight: 600; font-size: 18px; }
.line-unit { display: inline-block; animation: line-up 380ms var(--ease-out) both; animation-delay: calc(var(--line, 0) * 65ms); }
.line-replay { justify-self: start; margin-top: 6px; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.line-replay:active { scale: 0.96; }
@keyframes line-up { from { opacity: 0; translate: 0 14px; filter: blur(3px); } to { opacity: 1; translate: 0 0; filter: blur(0); } }
@media (prefers-reduced-motion: reduce) { .line-unit { animation: none; } }
```

```js
document.querySelectorAll('.line-reveal').forEach((box) => {
  box.querySelector('.line-replay').addEventListener('click', () => {
    box.querySelectorAll('.line-unit').forEach((el) => { el.style.animation = 'none'; void el.offsetWidth; el.style.animation = ''; });
  });
});
```

- **Common mistakes**: splitting a paragraph into eighty single-character `<span>`s popping out one by one, breaking screen readers and making users wait; each line flying in from `40px` away.
- **Reduced motion**: no translate or blur, the whole text shows directly.
- **Check**: `--action "click:.line-replay"`. In the frames the first line rises past halfway before the second follows, and the text sharpens quickly from slightly soft.
- **Reference**: [Rauno Freiberg Interaction Design](https://rauno.me/craft/interaction-design) on text entrances with micro offsets plus light blur.

## Image reveal

- **Purpose**: guidance. Avoids a white flash before a large image decodes, letting the picture settle steadily inside its frame.
- **Feel**: frame mask or opacity with `420ms --ease-out`; inner image micro-scale with `flow`.
- **How**: the container fixes its aspect ratio (`aspect-ratio`) to hold the space, so the image never pushes the text below once loaded. Set `data-ready` to `true` only once the image is decoded (`img.decode()` or `complete`): the image settles from `scale: 1.03; opacity: 0` to `scale: 1; opacity: 1`, with the frame's `overflow: hidden` trimming the edges.
- **Code**:

```html
<div class="img-reveal" data-ready="true">
  <div class="img-frame"> <svg class="img-canvas" viewBox="0 0 240 120" aria-label="Sample cover"> <rect width="240" height="120" fill="#e4e4e7"/> <circle cx="72" cy="58" r="24" fill="#18181b"/> <path d="M90 120 155 62l65 58Z" fill="#71717a"/> </svg> </div> <button class="img-trigger" type="button">Replay reveal</button>
</div>
```

```css
.img-reveal { display: grid; gap: 8px; width: 260px; }
.img-frame { overflow: hidden; border-radius: 10px; background: #f4f4f5; aspect-ratio: 2 / 1; }
.img-canvas { display: block; width: 100%; height: 100%; opacity: 0; scale: 1.03; transition: opacity 360ms var(--ease-out), scale var(--spring-flow-duration) var(--spring-flow); }
.img-reveal[data-ready="true"] .img-canvas { opacity: 1; scale: 1; }
.img-trigger { justify-self: start; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.img-trigger:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .img-canvas { scale: 1; transition: opacity 150ms var(--ease-out); } }
```

```js
document.querySelectorAll('.img-reveal').forEach((box) => {
  box.querySelector('.img-trigger').addEventListener('click', () => {
    box.dataset.ready = 'false';
    requestAnimationFrame(() => requestAnimationFrame(() => { box.dataset.ready = 'true'; }));
  });
});
```

- **Common mistakes**: playing the reveal before the image loads, so it ends on a white frame; the image zooming in from `1.25×` like a violent camera pull.
- **Reduced motion**: no `1.03 → 1` scale, keep only a soft fade-in.
- **Check**: `--action "click:.img-trigger"`. In the frames the frame size stays fixed and the picture gently settles from slightly enlarged into place inside it.

## Skeleton to content

- **Purpose**: origin and feedback. Hands the waiting placeholder smoothly to real data, no flash, no height jump.
- **Feel**: skeleton fades out `140ms --ease-exit`; real content fades in `220ms --ease-out`.
- **How**: stack the skeleton block and the real card in the same grid cell (`grid-area: 1 / 1`) with matching size and line height. Before data arrives the skeleton only breathes softly between light and dark; once data arrives it stops breathing at once and fades out, while real content fades in directly in place (travel at most `4px` or a pure fade), no fancy fly-in.
- **Code**:

```html
<div class="skel-swap" data-loaded="true">
  <div class="skel-stage"> <div class="skel-layer skel-ghost" aria-hidden="true"> <span class="skel-bar"></span><span class="skel-bar short"></span> </div> <div class="skel-layer skel-real"> <strong>Balance this month $12,480</strong><span>Up 8.2% from last month</span> </div> </div> <button class="skel-btn" type="button">Simulate loading</button>
</div>
```

```css
.skel-swap { display: grid; gap: 8px; width: 260px; } .skel-stage { display: grid; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; } .skel-layer { grid-area: 1 / 1; display: grid; gap: 6px; } .skel-bar { height: 16px; border-radius: 5px; background: #e4e4e7; } .skel-bar.short { width: 60%; height: 13px; }
.skel-swap[data-loaded="false"] .skel-bar { animation: skel-pulse 1.1s var(--ease-in-out) infinite alternate; }
.skel-ghost { opacity: 1; transition: opacity 140ms var(--ease-exit); }
.skel-real { opacity: 0; translate: 0 4px; transition: opacity 140ms var(--ease-exit), translate 140ms var(--ease-exit); }
.skel-swap[data-loaded="true"] .skel-ghost { opacity: 0; pointer-events: none; }
.skel-swap[data-loaded="true"] .skel-real { opacity: 1; translate: 0 0; transition: opacity 220ms var(--ease-out), translate 220ms var(--ease-out); }
.skel-btn { justify-self: start; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.skel-btn:active { scale: 0.96; }
@keyframes skel-pulse { from { opacity: 0.55; } to { opacity: 1; } }
@media (prefers-reduced-motion: reduce) { .skel-real { translate: 0 0; } .skel-swap[data-loaded="false"] .skel-bar { animation: none; } }
```

```js
document.querySelectorAll('.skel-swap').forEach((box) => {
  const ghost = box.querySelector('.skel-ghost');
  box.querySelector('.skel-btn').addEventListener('click', () => { box.dataset.loaded = 'false'; ghost.addEventListener('transitionend', () => { box.dataset.loaded = 'true'; }, { once: true }); });
});
```

- **Common mistakes**: an `80px` skeleton and `140px` real content, so the whole page jumps at the switch; content already rendered while the skeleton's infinite shimmer keeps running in the background.
- **Reduced motion**: the skeleton holds space statically; once data is ready only opacity is swapped.
- **Check**: `--action "click:.skel-btn"`. In the frames the frame height stays the same, and real text appears in the same spot as the grey bars fade.

## Empty states

- **Purpose**: guidance. When filters return nothing or a list is cleared, catch the user gently and lead the eye to the way out.
- **Feel**: illustration and copy with `260ms --ease-out`; the way-out button `50ms` later with `snap`.
- **How**: an empty state is not a celebration, so keep the motion light: an icon or small illustration settles from `scale: 0.96; translate: 0 6px; opacity: 0`, with the description and the "Clear filters / Create" button following `50ms` later. Never give an empty-state illustration a permanent up-and-down floating loop.
- **Code**:

```html
<div class="empty-box" data-empty="true">
  <div class="empty-card"> <div class="empty-ico" aria-hidden="true">∅</div> <p class="empty-text">No results match the filters</p> <button class="empty-action" type="button">Reset filters</button> </div>
</div>
```

```css
.empty-box { width: 260px; padding: 18px; border: 1px dashed #d4d4d8; border-radius: 12px; background: #fafafa; text-align: center; }
.empty-ico { display: inline-grid; place-items: center; width: 36px; height: 36px; border-radius: 50%; background: #e4e4e7; color: #52525b; }
.empty-text { margin: 8px 0 12px; color: #52525b; }
.empty-action { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.empty-action:active { scale: 0.96; }
```

```js
import { stagger } from "./motion-kit.js";

document.querySelectorAll('.empty-box').forEach((box) => {
  const parts = box.querySelectorAll('.empty-ico, .empty-text, .empty-action');
  box.querySelector('.empty-action').addEventListener('click', () => {
    stagger(parts, { gap: 45, distance: 6, scale: 0.96, feel: 'out' });
  });
});
```

- **Common mistakes**: the empty state's magnifier or box icon floats up and down forever to grab attention; popping out of `scale(0)` like a prize dialog.
- **Reduced motion**: show the icon, description and action button directly.
- **Check**: `--action "click:.empty-action"`. In the frames the icon appears steadily first, the description and reset button follow, and once settled the picture is completely quiet.
