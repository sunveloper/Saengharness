# Scroll and pointer motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Scroll progress](#scroll-progress)
- [Scroll-driven chapters](#scroll-driven-chapters)
- [Snap chapters](#snap-chapters)
- [Restrained parallax](#restrained-parallax)
- [Sticky header shrink](#sticky-header-shrink)
- [Magnetic button](#magnetic-button)
- [Cursor highlight](#cursor-highlight)
- [3D tilt card](#3d-tilt-card)
- [Drag inertia](#drag-inertia)
- [Horizontal cards](#horizontal-cards)
- [Stepped wheel switch](#stepped-wheel-switch)
- [Hover link floating preview](#hover-link-floating-preview)

## Scroll progress

- **Purpose**: guidance. In a long article or long flow, show where the reader is and how much is left.
- **Feel**: progress is wired straight to the hand, with no extra slow easing on top.
- **How**: use a `2–3px` top bar line advanced through `scaleX(var(--p, 0))` (`transform-origin: left`). Browsers with CSS Scroll-Driven Animations use `animation-timeline: scroll(root)` directly; otherwise update `--p` with `requestAnimationFrame` inside a `scroll` event. Do not add it on short pages (under two screens) or back-office workbenches.
- **Code**: 

```html
<div class="prog-demo">
  <div class="prog-track"><div class="prog-bar"></div></div>
  <button class="prog-step" type="button">Advance reading progress</button>
</div>
```

```css
.prog-demo { width: 280px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.prog-track { height: 4px; margin-bottom: 12px; border-radius: 99px; background: #e4e4e7; overflow: hidden; }
.prog-bar { height: 100%; background: #18181b; transform-origin: left center; scale: var(--p, 0.25) 1; transition: scale 160ms var(--ease-out); }
@supports (animation-timeline: scroll()) { .prog-bar[data-scroll-bound="true"] { animation: scroll-grow linear both; animation-timeline: scroll(nearest); } }
@keyframes scroll-grow { from { scale: 0 1; } to { scale: 1 1; } }
.prog-step { padding: 7px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.prog-step:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .prog-bar { transition: none; } }
```

```js
document.querySelectorAll('.prog-demo').forEach((box) => {
  const bar = box.querySelector('.prog-bar');
    let p = 0.25; box.querySelector('.prog-step').addEventListener('click', () => { p = p >= 1 ? 0.25 : Number((p + 0.25).toFixed(2)); bar.style.setProperty('--p', p);
  });
});
```

- **Common mistakes**: `width: 0% → 100%` plus `transition: width .5s ease`, so on fast scrolling the bar lags half a beat and reflows every frame.
- **Reduced motion**: keep the bar indicating position directly (it is an information indicator, not decorative displacement), drop the transition delay.
- **Check**: `--action "click:.prog-step"`. In the frames the black bar extends proportionally left to right with its left end anchored.
- **Reference**: [Chrome Scroll-driven Animations](https://developer.chrome.com/docs/css-ui/scroll-driven-animations), usage of the `scroll()` timeline.

## Scroll-driven chapters

- **Purpose**: guidance. At the key turning points of a long narrative landing page, let one or two core charts unfold with scroll.
- **Feel**: progress bound directly to the scroll position, or `flow` on entering the viewport.
- **How**: give at most 1–2 core chapters per page that truly need guidance a scroll-driven unfold; ordinary body blocks, doc pages and back-office lists show directly. Modern browsers use `animation-timeline: view()` with `animation-range: entry 15% cover 35%`; otherwise fall back to `IntersectionObserver` triggering `translate: 0 12px → 0 0` once. The state must not get stuck when scrolling back.
- **Code**: 

```html
<div class="chapter-card" data-in="true">
  <div class="chapter-meter"><span class="chapter-fill"></span></div> <p class="chapter-caption">Key chapter: unfolds with the viewport</p> <button class="chapter-btn" type="button">Simulate scroll in</button>
</div>
```

```css
.chapter-card { width: 280px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.chapter-meter { height: 8px; border-radius: 99px; background: #f4f4f5; overflow: hidden; }
.chapter-fill { display: block; height: 100%; background: #18181b; transform-origin: left center; scale: 0.2 1; transition: scale var(--spring-flow-duration) var(--spring-flow); }
.chapter-caption { margin: 8px 0 10px; opacity: 0.5; translate: 0 8px; transition: opacity 280ms var(--ease-out), translate 280ms var(--ease-out); }
.chapter-card[data-in="true"] .chapter-fill { scale: 0.88 1; }
.chapter-card[data-in="true"] .chapter-caption { opacity: 1; translate: 0 0; }
.chapter-btn { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.chapter-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .chapter-fill, .chapter-caption { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.chapter-card').forEach((card) => {
  card.querySelector('.chapter-btn').addEventListener('click', () => {
    card.dataset.in = 'false';
    requestAnimationFrame(() => requestAnimationFrame(() => { card.dataset.in = 'true'; }));
  });
});
```

- **Common mistakes**: hanging a scroll fade-in-and-rise on every `<section>` of the page (triggers `scroll-reveal-everywhere`); needing to scroll to an exact pixel before text is readable.
- **Reduced motion**: show chapter content and charts in their final complete state, with no displacement on scroll.
- **Check**: `--action "click:.chapter-btn"`. In the frames the chart progress and caption settle smoothly in the same direction, with no large fly-in.

## Snap chapters

- **Purpose**: guidance and origin. In a fixed text-left image-right layout or a full-screen step demo, switch the active step indicator.
- **Feel**: step indicator and image switch use `glide`.
- **How**: use native `scroll-snap-type: y proximity` (be careful with `mandatory`, which locks the user), and update the left indicator and right visual only when the chapter really changes: the old visual drifts up `-8px` and fades out, the new one rises from `8px` below and fades in. Long reading pages and form pages should not use scroll snapping.
- **Code**: 

```html
<div class="snap-stage" data-step="1">
  <div class="snap-tabs"> <button class="snap-tab" type="button" data-to="1">01 Capture</button> <button class="snap-tab" type="button" data-to="2">02 Verify</button> </div> <div class="snap-view"> <div class="snap-pane pane-1">Auto-capture first screen and interaction frames</div> <div class="snap-pane pane-2">Compare displacement amplitude with duration cap</div> </div>
</div>
```

```css
.snap-stage { width: 280px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.snap-tabs { display: flex; gap: 6px; margin-bottom: 10px; }
.snap-tab { padding: 6px 10px; border: 1px solid #e4e4e7; border-radius: 7px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 150ms var(--ease-out), color 150ms var(--ease-out); }
.snap-tab:active { scale: 0.96; }
.snap-stage[data-step="1"] .snap-tab[data-to="1"], .snap-stage[data-step="2"] .snap-tab[data-to="2"] { background: #18181b; color: #fff; border-color: #18181b; }
.snap-view { display: grid; padding: 12px; border-radius: 8px; background: #f4f4f5; overflow: hidden; }
.snap-pane { grid-area: 1 / 1; opacity: 0; translate: 0 8px; transition: opacity 150ms var(--ease-exit), translate 150ms var(--ease-exit); }
.snap-stage[data-step="1"] .pane-1, .snap-stage[data-step="2"] .pane-2 { opacity: 1; translate: 0 0; transition: opacity 220ms var(--ease-out), translate var(--spring-glide-duration) var(--spring-glide); }
@media (prefers-reduced-motion: reduce) { .snap-pane { translate: 0 0; transition: opacity 120ms var(--ease-out); } }
```

```js
document.querySelectorAll('.snap-stage').forEach((stage) => {
  stage.querySelectorAll('.snap-tab').forEach((btn) => {
    btn.addEventListener('click', () => { stage.dataset.step = btn.dataset.to; });
  });
});
```

- **Common mistakes**: hijacking the wheel on an ordinary marketing page so it may scroll only one screen at a time; visual and text flying in opposite directions on chapter switch.
- **Reduced motion**: chapter visuals only fade in place; drop the snap displacement.
- **Check**: `--action "click:.snap-tab[data-to='2']"`. In the frames the old step fades out and the new step fills in from below over a short distance.

## Restrained parallax

- **Purpose**: brand. Use a tiny speed difference to separate foreground and background spatially.
- **Feel**: wired directly to scroll, or smoothed with `flow`; maximum relative displacement no more than `12–16px`.
- **How**: add a `0.05–0.1` speed difference only to the one hero image or background layer on the first screen, capping page displacement within `16px`. **When not to use**: never use parallax on text paragraphs, forms, data tables or dense card areas, or line spacing seems to swell and shrink while reading. If frame rate is unstable on touch devices, turn parallax off and keep things statically aligned.
- **Code**: 

```html
<div class="parallax-box" data-shifted="false">
  <div class="parallax-bg">Background layer (6px shift)</div> <div class="parallax-fg">Foreground card (12px shift)</div> <button class="parallax-btn" type="button">Simulate scroll parallax</button>
</div>
```

```css
.parallax-box { position: relative; width: 280px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; overflow: hidden; }
.parallax-bg { padding: 10px; border-radius: 8px; background: #f4f4f5; color: #71717a; font-size: 13px; translate: 0 0; transition: translate var(--spring-flow-duration) var(--spring-flow); }
.parallax-fg { margin: -6px 0 10px 16px; padding: 10px 12px; border: 1px solid #d4d4d8; border-radius: 8px; background: #fff; box-shadow: 0 6px 16px rgba(0,0,0,.08); translate: 0 0; transition: translate var(--spring-flow-duration) var(--spring-flow); }
.parallax-box[data-shifted="true"] .parallax-bg { translate: 0 -6px; }
.parallax-box[data-shifted="true"] .parallax-fg { translate: 0 -12px; }
.parallax-btn { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.parallax-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .parallax-bg, .parallax-fg, .parallax-box[data-shifted="true"] .parallax-bg, .parallax-box[data-shifted="true"] .parallax-fg { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.parallax-box').forEach((box) => {
  box.querySelector('.parallax-btn').addEventListener('click', () => {
    box.dataset.shifted = box.dataset.shifted !== 'true';
  });
});
```

- **Common mistakes**: three or four layers each moving `60px` or more in different directions, which makes scrolling dizzying; putting buttons on a parallax layer so they are hard to hit.
- **Reduced motion**: lock foreground and background to `translate: 0 0` and scroll rigidly with the page.
- **Check**: `--action "click:.parallax-btn"`. In the frames foreground and background shift slightly in the same direction, foreground `12px` and background `6px`, with clear layers and no excess.

## Sticky header shrink

- **Purpose**: guidance. On scrolling down into reading mode, tighten the top bar to give screen space to the body.
- **Feel**: `glide` (or `220ms --ease-out`).
- **How**: do not reflow `height` and `padding` frame by frame. Give the bar a fixed height and, once scrolled past a threshold (such as `32px`), switch `data-compact="true"` once: the bar background gains a border and shadow, and the inner row or subtitle tightens with `scale` / `translate`; leave a hysteresis band of at least `12px` so it does not flutter up and down at the threshold.
- **Code**: 

```html
<div class="sticky-demo" data-compact="false">
  <header class="sticky-bar"> <strong class="sticky-brand">Oil Studio</strong> <span class="sticky-sub">v2.4 Workbench</span> <button class="sticky-toggle" type="button">Toggle compact state</button> </header>
</div>
```

```css
.sticky-demo { width: 300px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fafafa; overflow: hidden; }
.sticky-bar { display: flex; align-items: center; justify-content: space-between; padding: 12px 14px; background: #fff; border-bottom: 1px solid transparent; transform-origin: top center; transition: translate 220ms var(--ease-out), border-color 220ms var(--ease-out), box-shadow 220ms var(--ease-out); }
.sticky-brand { display: inline-block; transform-origin: left center; transition: scale 220ms var(--ease-out); }
.sticky-sub { font-size: 12px; color: #71717a; transition: opacity 150ms var(--ease-exit), translate 150ms var(--ease-exit); }
.sticky-toggle { padding: 5px 10px; border: 0; border-radius: 6px; background: #18181b; color: #fff; font: inherit; font-size: 13px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sticky-toggle:active { scale: 0.96; }
.sticky-demo[data-compact="true"] .sticky-bar { border-color: #e4e4e7; box-shadow: 0 4px 12px rgba(0,0,0,.05); }
.sticky-demo[data-compact="true"] .sticky-brand { scale: 0.92; }
.sticky-demo[data-compact="true"] .sticky-sub { opacity: 0; translate: 0 -4px; }
@media (prefers-reduced-motion: reduce) { .sticky-bar, .sticky-brand, .sticky-sub { scale: 1; translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.sticky-demo').forEach((demo) => {
  demo.querySelector('.sticky-toggle').addEventListener('click', () => {
    demo.dataset.compact = demo.dataset.compact !== 'true';
  });
});
```

- **Common mistakes**: no hysteresis at the threshold, so after the bar shrinks the page gets shorter and triggers enlarging again, in an endless twitch; changing document-flow height on shrink and tugging the body upward.
- **Reduced motion**: switch the bar's bottom border and compact style directly, with no scale transition.
- **Check**: `--action "click:.sticky-toggle"`. In the frames the subtitle fades out, the main title tightens slightly, the bottom shadow appears, and the outer frame does not jump.

## Magnetic button

- **Purpose**: brand and feedback. When the pointer nears the main call to action, reach out gently to it to strengthen the tactile feel.
- **Feel**: `180ms --ease-out` on approach; `snap` to reset on leaving.
- **How**: strictly limit the button's maximum offset to `3–4px` (the text may move `1px` further in the same direction). **When not to use**: never use magnetism on side-by-side toolbar icons, dense table actions or the "Cancel/Delete" in a dialog, where neighbouring buttons are easily mis-clicked; at most 1 standalone primary CTA per page. Touch devices (`@media (hover: none)`) have no hover pointer, so do not enable it and keep only the `:active` press scale.
- **Code**: 

```html
<button class="mag-btn" type="button">
  <span class="mag-label">Book a demo</span>
</button>
```

```css
.mag-btn { padding: 10px 18px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; translate: var(--mx, 0px) var(--my, 0px); scale: 1; transition: translate var(--spring-snap-duration) var(--spring-snap), scale 160ms var(--ease-out); }
.mag-btn:hover { translate: var(--mx, 3px) var(--my, -2px); scale: 1.02; transition: translate 180ms var(--ease-out), scale 160ms var(--ease-out); }
.mag-btn:active { scale: 0.96; transition: scale 90ms var(--ease-out); }
.mag-label { display: inline-block; pointer-events: none; }
@media (hover: none), (prefers-reduced-motion: reduce) { .mag-btn, .mag-btn:hover, .mag-btn:active { translate: 0 0; scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.mag-btn').forEach((btn) => {
  btn.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch') return; const r = btn.getBoundingClientRect(); const dx = Math.max(-4, Math.min(4, ((e.clientX - (r.left + r.width / 2)) / r.width) * 8)); const dy = Math.max(-3, Math.min(3, ((e.clientY - (r.top + r.height / 2)) / r.height) * 6)); btn.style.setProperty('--mx', `${dx.toFixed(1)}px`); btn.style.setProperty('--my', `${dy.toFixed(1)}px`); }); btn.addEventListener('pointerleave', () => { btn.style.setProperty('--mx', '0px'); btn.style.setProperty('--my', '0px');
  });
});
```

- **Common mistakes**: a magnetic radius that is too large with `15–20px` offset, so the button chases the mouse as it tries to leave; a slow sheep-like spring that wobbles several times on release.
- **Reduced motion**: lock `translate: 0 0`, keeping only the brightness change on click.
- **Check**: `--action "hover:.mag-btn" --action "unhover" --action "click:.mag-btn"`. In the frames the button leans 3px toward the pointer on hover and returns to center cleanly on leave.

## Cursor highlight

- **Purpose**: brand and guidance. Use soft local reflection to outline the material edge of dark or thin-bordered cards.
- **Feel
- **How**: control a `radial-gradient` pseudo-element layer with the card's CSS variables `--gx`, `--gy`, and raise `opacity` from `0` to `1` on hover; never use a big full-screen orb following the mouse that blocks the view. **When not to use**: do not use cursor highlight in long reading areas, form input areas or high-contrast light-background tables, where it becomes visual noise. On touch devices (`hover: none`) hide the glow by default and keep a static border.
- **Code**: 

```html
<button class="glow-card" type="button">
  <strong>Local material highlight</strong>
  <span>Lights the border and surface only as the pointer passes</span>
</button>
```

```css
.glow-card { position: relative; display: grid; gap: 4px; width: 260px; padding: 14px; text-align: left; border: 1px solid #3f3f46; border-radius: 12px; background: #18181b; color: #f4f4f5; font: inherit; cursor: pointer; overflow: hidden; transition: scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.glow-card::before { content: ""; position: absolute; inset: 0; pointer-events: none; opacity: 0; background: radial-gradient(160px circle at var(--gx, 50%) var(--gy, 50%), rgba(255,255,255,.14), transparent 75%); transition: opacity 180ms var(--ease-out); }
.glow-card:hover { border-color: #71717a; }
.glow-card:hover::before { opacity: 1; }
.glow-card:active { scale: 0.985; }
.glow-card span { font-size: 13px; color: #a1a1aa; }
@media (hover: none), (prefers-reduced-motion: reduce) { .glow-card::before { display: none; } }
```

```js
document.querySelectorAll('.glow-card').forEach((card) => {
  card.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch') return; const r = card.getBoundingClientRect(); card.style.setProperty('--gx', `${Math.round(e.clientX - r.left)}px`); card.style.setProperty('--gy', `${Math.round(e.clientY - r.top)}px`);
  });
});
```

- **Common mistakes**: a global custom mouse orb with a `300ms` delayed trail; a glow so bright that white text is hard to read.
- **Reduced motion**: hide the radial glow layer and keep only the border brightening on hover.
- **Check**: `--action "hover:.glow-card" --action "click:.glow-card"`. In the frames the soft glow appears inside the card on hover without overflowing the edge, and click gives a press response.

## 3D tilt card

- **Purpose**: brand. Give a single membership card, badge or hardware showcase card a little physical flip sheen.
- **Feel**: tilt angle `180ms --ease-out`; return to flat on leaving `glide`.
- **How**: `perspective: 800px`, maximum rotation strictly within `3–4deg`. **When not to use**: never use 3D tilt on business cards that hold clickable buttons, inputs or multi-line small text, because tilting blurs text and shifts button hit areas; at most 1 showcase card per screen. Touch devices bind no gyroscope and do no touch tilt, staying flat.
- **Code**: 

```html
<button class="tilt-card" type="button">
  <strong>Collector's black card · 042</strong>
  <span>Tilt capped at 4°, returns smoothly on leave</span>
</button>
```

```css
.tilt-card { display: grid; gap: 6px; width: 260px; padding: 16px; text-align: left; border: 1px solid #d4d4d8; border-radius: 12px; background: linear-gradient(135deg, #fff, #f4f4f5); font: inherit; cursor: pointer; transform: perspective(800px) rotateX(var(--rx, 0deg)) rotateY(var(--ry, 0deg)); transition: transform var(--spring-glide-duration) var(--spring-glide), box-shadow 200ms var(--ease-out), scale 100ms var(--ease-out); }
.tilt-card:hover { --rx: 3deg; --ry: -3deg; box-shadow: 0 10px 24px rgba(0,0,0,.1); transition: transform 180ms var(--ease-out), box-shadow 180ms var(--ease-out), scale 100ms var(--ease-out); }
.tilt-card:active { scale: 0.98; }
.tilt-card span { font-size: 13px; color: #52525b; }
@media (hover: none), (prefers-reduced-motion: reduce) { .tilt-card, .tilt-card:hover { transform: none; scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.tilt-card').forEach((card) => {
  card.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch') return; const r = card.getBoundingClientRect(); const rx = (((e.clientY - r.top) / r.height - 0.5) * -6).toFixed(2); const ry = (((e.clientX - r.left) / r.width - 0.5) * 6).toFixed(2); card.style.setProperty('--rx', `${rx}deg`); card.style.setProperty('--ry', `${ry}deg`); }); card.addEventListener('pointerleave', () => { card.style.setProperty('--rx', '0deg'); card.style.setProperty('--ry', '0deg');
  });
});
```

- **Common mistakes**: pushing the tilt to `15–20deg` so it looks like a playing card tumbling; adding 3D tilt to a whole row of 8 feature cards so the whole row sways as the mouse sweeps.
- **Reduced motion**: drop the 3D perspective rotation and only deepen the shadow on hover.
- **Check**: `--action "hover:.tilt-card" --action "unhover" --action "click:.tilt-card"`. In the frames the card tilts 3° slightly with a soft shadow and returns steadily on leave.

## Drag inertia

- **Purpose**: feedback and origin. After release, slide along the release velocity to the nearest dock point, with a damped rebound at the end.
- **Feel**: while following the hand, write displacement directly; on release, settle with `glide`, carrying the release velocity.
- **How**: hand the whole track to `drag()` for horizontal dragging and write the dock points into `snaps`. On release, project the landing point forward by the release velocity and drop into the dock nearest the projected landing, so a light flick can reach the next dock. Pulling on from the first or last dock gets resistance from the `drag()` rubber band (heavier the further you pull) and springs back to the boundary on release. The button is another entry to the same set of positions.
- **Code**: 

```html
<div class="flick-track" data-pos="0">
  <div class="flick-Shuttle"> <span class="flick-chip">Group 1</span> <span class="flick-chip">Group 2</span> </div> <button class="flick-next" type="button">Nudge to next dock</button>
</div>
```

```css
.flick-track { width: 260px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; overflow: hidden; }
.flick-Shuttle { display: flex; gap: 10px; margin-bottom: 10px; cursor: grab; user-select: none; }
.flick-chip { flex: 0 0 180px; padding: 14px; border-radius: 8px; background: #f4f4f5; font-weight: 500; }
.flick-next { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.flick-next:active { scale: 0.96; }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.flick-track').forEach((track) => {
  const STOPS = [0, -110];
  const ctl = drag(track.querySelector('.flick-Shuttle'), {
    axis: 'x', min: STOPS[STOPS.length - 1], max: STOPS[0], snaps: STOPS,
    onSettle: (x) => { track.dataset.pos = String(STOPS.indexOf(x)); },
  });
  track.querySelector('.flick-next').addEventListener('click', () => ctl.set(ctl.get() === STOPS[0] ? STOPS[1] : STOPS[0]));
});
```

- **Common mistakes**: stopping dead halfway after release without settling; looking only at how far it was dragged, not how fast it was flicked; pulling on past the last page with no reaction, so it is unclear whether it is stuck or there is no more content; only the button can change docks and finger drag does nothing.
- **Reduced motion**: keep follow-the-hand dragging; after release or a button click, switch directly to the target dock, with no inertial glide or overscroll rebound.
- **Check**: `--action "click:.flick-next"`. In the frames the track picks up speed quickly then settles with damping on the second group, without overshoot wobble. Confirm by hand: a light flick reaches the next dock; pulling left on the last dock gets heavier and springs back on release.
- **Reference**: [WWDC Animate with springs](https://developer.apple.com/videos/play/wwdc2023/10158/), on handing gesture release velocity to a no-overshoot spring.

## Horizontal cards

- **Purpose**: guidance and origin. Let a gallery or recommendation cards of the same level switch horizontally and smoothly, with the same entry on desktop and touch.
- **Feel**: card displacement `glide`; hover lift `180ms --ease-out`.
- **How**: on touch use native horizontal scrolling with `scroll-snap-type: x mandatory`; on desktop add left and right buttons (touch has no hover, so the paging entry cannot appear only on `:hover`). A single card lifts at most `3px` on hover. On page change the whole track advances in one direction, and at the first or last page it bumps (`10–12px`) lightly and rebounds.
- **Code**: 

```html
<div class="rail-box" data-index="0">
  <div class="rail-head"> <strong>Featured templates</strong> <button class="rail-btn" type="button">Next</button> </div> <div class="rail-viewport"> <div class="rail-strip"> <div class="rail-card">01 Finance dashboard</div> <div class="rail-card">02 Engineering weekly</div> </div> </div>
</div>
```

```css
.rail-box { width: 280px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.rail-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; }
.rail-btn { padding: 5px 10px; border: 0; border-radius: 6px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.rail-btn:active { scale: 0.96; }
.rail-viewport { overflow: hidden; }
.rail-strip { display: flex; gap: 10px; translate: 0 0; transition: translate var(--spring-glide-duration) var(--spring-glide); }
.rail-box[data-index="1"] .rail-strip { translate: -150px 0; }
.rail-card { flex: 0 0 180px; padding: 16px 14px; border: 1px solid #e4e4e7; border-radius: 9px; background: #fafafa; translate: 0 0; transition: translate 180ms var(--ease-out), box-shadow 180ms var(--ease-out); }
.rail-card:hover { translate: 0 -3px; box-shadow: 0 6px 16px rgba(0,0,0,.08); }
@media (prefers-reduced-motion: reduce) { .rail-strip, .rail-card, .rail-card:hover { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.rail-box').forEach((box) => {
  box.querySelector('.rail-btn').addEventListener('click', () => {
    box.dataset.index = box.dataset.index === '1' ? '0' : '1';
  });
});
```

- **Common mistakes**: autoplay that jumps by itself every 2 seconds so the card slides away just as the user is about to click; hiding the left and right paging buttons inside `:hover` so touch and tablets cannot page.
- **Reduced motion**: a click on paging jumps straight to the next card position, and cards do not lift on hover.
- **Check**: `--action "hover:.rail-card" --action "click:.rail-btn"`. In the frames a hovered card floats 3px, and after a click the whole track glides left and docks.

## Stepped wheel switch

- **Purpose**: origin and feedback. Merge one wheel or trackpad inertia sequence into a one-gesture-one-step chapter switch (One-Gesture-One-Step), supporting mid-way reverse redirect and a `12px` bump-and-rebound at the ends.
- **When to use / when not to**: for full-screen cover pieces, step-by-step showrooms or storyboard switches (matches the GSAP Observer pattern); never intercept the wheel for stepped switching in ordinary long reading, product lists or back-office workbenches.
- **Feel and exact values**: chapter stage displacement uses `glide` (about `497ms`, no overshoot); the out-of-bounds rebound goes `12px` and back (`90ms --ease-out` out, `snap` back); the inertia cooldown lock is `420ms`, ensuring one light trackpad swipe advances exactly one step.
- **How**: listen to `wheel` and the up/down button clicks; if a reverse command arrives mid-switch, `play()` reverses smoothly from the current computed position (`retarget`); when going up from step 1 or down from the last step, trigger a `12px` damped bump.
- **Code**: 

```html
<div class="step-wheel" data-idx="0">
  <div class="sw-bar">
    <span class="sw-status">Scene 1 / 3 · inertia merged, one step per gesture</span>
    <div class="sw-btns">
      <button class="sw-prev" type="button">↑ Previous scene</button>
      <button class="sw-next" type="button">↓ Next scene</button>
    </div>
  </div>
  <div class="sw-viewport">
    <div class="sw-track">
      <div class="sw-slide">01 · Detect wheel intent, lock the aftershock so it does not chain-jump</div>
      <div class="sw-slide">02 · A reverse input mid-way reverses from the current position</div>
      <div class="sw-slide">03 · Bump lightly 12px and rebound at the ends</div>
    </div>
  </div>
</div>
```

```css
.step-wheel { width: 290px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.sw-bar { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; font-size: 12px; }
.sw-btns { display: flex; gap: 4px; }
.sw-prev, .sw-next { padding: 5px 9px; border: 1px solid #d4d4d8; border-radius: 6px; background: #faf8f1; color: #18181b; font: inherit; font-size: 11.5px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sw-prev:active, .sw-next:active { scale: 0.96; }
.sw-viewport { height: 76px; border-radius: 9px; background: #18221e; color: #faf8f1; overflow: hidden; }
.sw-track { display: grid; grid-auto-rows: 76px; }
.sw-slide { display: flex; align-items: center; padding: 0 14px; font-size: 13px; }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.step-wheel').forEach((box) => {
  const track = box.querySelector('.sw-track');
  const status = box.querySelector('.sw-status');
  const h = 76, max = 2;
  let idx = 0, locked = false;
  const go = async (dir) => {
    const next = idx + dir;
    if (next < 0 || next > max) {
      const base = -idx * h;
      const bump = base - dir * 12;
      await play(track, [{ translate: `0 ${base}px` }, { translate: `0 ${bump}px`, offset: 0.35 }, { translate: `0 ${base}px` }], { feel: 'snap', duration: 240 });
      return;
    }
    const prevY = -idx * h;
    idx = next;
    box.dataset.idx = String(idx);
    status.textContent = `Scene ${idx + 1} / 3 · inertia merged, one step per gesture`;
    play(track, [{ translate: `0 ${prevY}px` }, { translate: `0 ${-idx * h}px` }], { feel: 'glide' });
  };
  box.querySelector('.sw-next').addEventListener('click', () => go(1));
  box.querySelector('.sw-prev').addEventListener('click', () => go(-1));
  box.addEventListener('wheel', (e) => {
    e.preventDefault();
    if (locked || Math.abs(e.deltaY) < 8) return;
    locked = true;
    go(e.deltaY > 0 ? 1 : -1);
    setTimeout(() => { locked = false; }, 420);
  }, { passive: false });
});
```

- **Common mistakes**: triggering a screen switch on every `wheel` event, so one swipe on an Apple trackpad jumps 3 screens; swallowing reverse-direction keys entirely while the animation plays.
- **Reduced motion**: `play()` strips the `translate` vertical scroll animation automatically and switches the chapter text directly.
- **Check**: `--action "click:.sw-next" --action "click:.sw-prev"`. In the frames clicking next scene advances one step vertically and smoothly; clicking previous scene on the first scene shows a `12px` bump.

## Hover link floating preview

- **Purpose**: guidance and origin. In a compact portfolio directory or article list, when a row is hovered or keyboard-fo
- **When to use / when not to**: for portfolio indexes, case directories and footnote citation previews; the preview layer must have `pointer-events: none` so it never blocks clicks on the link itself, and keyboard `focus-visible` must show the same preview.
- **Feel and exact values**: float out with `enter(..., { from: "up", distance: 8, scale: 0.96, feel: "glide" })`; as the pointer moves horizontally within a row, the preview card follows horizontally by `(px - 0.5) * 20px` (`180ms --ease-out`); on leave use `exit()` to vanish faster.
- **How**: all rows share one preview layer `.hlp-float`; when sweeping quickly between rows, only smoothly switch the layer's position and cover color block, never destroy and rebuild the node repeatedly.
- **Code**: 

```html
<div class="hlp-list">
  <a class="hlp-row" href="#case-1" data-tag="01 · Jiangnan garden sketches">
    <span>01 · Jiangnan garden sketch collection</span><small>2026 exhibition →</small>
  </a>
  <a class="hlp-row" href="#case-2" data-tag="02 · Song dynasty movable type">
    <span>02 · A study of Song dynasty movable-type typesetting</span><small>2026 special issue →</small>
  </a>
  <div class="hlp-float" aria-hidden="true" hidden>
    <div class="hlp-thumb"></div>
    <span class="hlp-cap">01 · Jiangnan garden sketches</span>
  </div>
</div>
```

```css
.hlp-list { position: relative; width: 290px; padding: 10px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; display: grid; gap: 6px; }
.hlp-row { display: flex; justify-content: space-between; align-items: center; padding: 10px 12px; border-radius: 8px; background: #faf8f1; color: #18181b; text-decoration: none; font-size: 13px; transition: background-color 150ms var(--ease-out), scale 100ms var(--ease-out); }
.hlp-row:hover, .hlp-row:focus-visible { background: #ece8dc; }
.hlp-row:active { scale: 0.985; }
.hlp-row small { color: #71717a; font-size: 11.5px; }
.hlp-float { position: absolute; right: 16px; top: -6px; width: 148px; padding: 8px; border-radius: 10px; background: #18221e; color: #faf8f1; box-shadow: 0 12px 24px rgba(0,0,0,.18); pointer-events: none; z-index: 3; transform: translateX(var(--dx, 0px)); transition: transform 180ms var(--ease-out); }
.hlp-float[hidden] { display: none; }
.hlp-thumb { height: 44px; border-radius: 6px; background: linear-gradient(135deg, #5f7f6c, #d4af37); margin-bottom: 6px; }
.hlp-cap { display: block; font-size: 11px; color: #c9d3c8; }
@media (prefers-reduced-motion: reduce) { .hlp-float { transform: none !important; transition: none; } }
```

```js
import { enter, exit } from "./motion-kit.js";

document.querySelectorAll('.hlp-list').forEach((list) => {
  const floatEl = list.querySelector('.hlp-float');
  const cap = list.querySelector('.hlp-cap');
  const show = (row) => {
    cap.textContent = row.dataset.tag || '';
    if (floatEl.hidden) enter(floatEl, { from: 'up', distance: 8, scale: 0.96, feel: 'glide' });
  };
  const hide = () => { if (!floatEl.hidden) exit(floatEl, { to: 'down', distance: 6, scale: 0.96 }); };
  list.querySelectorAll('.hlp-row').forEach((row) => {
    row.addEventListener('pointerenter', () => show(row));
    row.addEventListener('focus', () => show(row));
    row.addEventListener('blur', hide);
    row.addEventListener('click', (e) => { e.preventDefault(); show(row); });
    row.addEventListener('pointermove', (e) => {
      const r = row.getBoundingClientRect();
      const px = (e.clientX - r.left) / r.width;
      floatEl.style.setProperty('--dx', `${((px - 0.5) * 20).toFixed(1)}px`);
    });
  });
  list.addEventListener('pointerleave', hide);
});
```

- **Common mistakes**: the preview image has no `pointer-events: none`, so when it floats out right under the mouse it makes `mouseleave / mouseenter` flicker wildly; the preview being clipped near the right edge of the viewport.
- **Reduced motion**: the preview card fades in and out in place, with the pointer-following horizontal offset cancelled.
- **Check**: `--action "hover:.hlp-row:first-child" --action "unhover"`. In the frames, hovering the first row makes the small preview card float up softly from 8px below, and it retracts quickly after leaving.
