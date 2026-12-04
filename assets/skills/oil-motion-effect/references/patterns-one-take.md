# One take

Main entry: [patterns.md](patterns.md).

## Contents

- [How to do a one take](#how-to-do-a-one-take)
- [One take inside a component](#one-take-inside-a-component)
- [Search: button grows into an input, then a results panel](#search-button-grows-into-an-input-then-a-results-panel)
- [Upload: file block lands as a row, progress bar shrinks to a check](#upload-file-block-lands-as-a-row-progress-bar-shrinks-to-a-check)
- [Scroll-driven shopping one take](#scroll-driven-shopping-one-take)
- [Click-driven list to detail to fullscreen](#click-driven-list-to-detail-to-fullscreen)
- [Cross-page view transition one take](#cross-page-view-transition-one-take)

## How to do a one take

A one take is not stitching four or five pages together with fades; it makes the user feel the camera never cut from start to finish. Hold seven things before starting:

1. **One subject runs through the whole piece**: pick the one core visual subject that travels from start to end (such as the chosen product image or work cover). The image at its place in the list is set to `visibility: hidden`, and what really moves is the single float node `.ot-float` on the top layer of the stage; from list to detail to shopping bag, it is always this same DOM node changing size and position, with no node swap and no crossfade between an old and a new image.
2. **Measure the rectangle of each key state and interpolate frame by frame**: at init and on `resize`, first put the moving drawer or float back in place temporarily, use `getBoundingClientRect()` to measure the subject's target slot rectangle in each scene (grid thumbnail `K0`, detail main image `K1`, bag round thumbnail `K2`, checkout button `CO`), and convert them to unscaled coordinates `{ x, y, w, h }` inside the stage. At render time linearly interpolate (`lerp`) coordinates and `borderRadius` frame by frame by the segment progress `seg(p, a, b)`. If the bag drawer holding the target slot is itself sliding in from the right, add the drawer's horizontal displacement at that moment `(1 - drawerIn) * drawer width` to the interpolation end point, so the image drops exactly into the slot.
3. **Scroll-driven + inertial follow**: give the outer area plenty of scroll travel (such as `height: 420vh`) and stick the inner stage `position: sticky; top: 0; height: 100vh` at the viewport center. The `scroll` event only updates the target progress `target` (`0` to `1`); in a `requestAnimationFrame` loop follow with damping `current += (target - current) * 0.16`, and stop the loop when the difference is below `0.0005`; even if the user turns a clicky notched mechanical wheel, the camera still advances smoothly.
4. **Push the background back with a scrim, not by making text translucent**: when the bag drawer or a foreground layer slides in, lay a scrim `.ot-scrim` of the same color as the page paper base (such as `#faf8f1`) over the base UI and push its opacity to `0.72`, so the text and images behind retreat as a whole into a thin mist; do not change the `opacity` of the text and images behind to `0.3` directly, or strokes showing the texture through look dirty.
5. **The button grows into the next page**: when the last scene goes from the "Check out" button to the "Order submitted" completion page, let the completion page fill the stage and expand with `clip-path: inset(top right bottom left round radius)` from the exact rectangle `CO` of the checkout button and its pill radius (`24px`) to the full screen (`0 0 0 0 round 14px`). Visually the green button itself grows into the whole completion page.
6. **Reversible throughout**: every element's displacement, size, radius, scrim opacity, SVG stroke (`stroke-dashoffset`) and chapter caption is written as a pure function `render(p)` of progress `p`, with no one-shot timers or irreversible boolean locks along the way; when the user scrolls back or taps back, `p` decreases and the camera retraces the way back.
7. **Stop at a key frame under reduced motion**: when `matchMedia('(prefers-reduced-motion: reduce)').matches` is true, set the outer height back to `auto`, attach no scroll listener, and call `render(0.45)` once to stop on the most information-complete detail frame; a click-driven one take switches directly to the target state.

## One take inside a component

A one take is not only for whole-page transitions. Every state change inside a component follows the same rules:

1. **New things change from old things.** A newly appearing element on screen must morph from an element already on screen or grow from the place that triggered it; no fading in a new panel, icon or state out of nowhere.
2. **One surface all the way through.** If a button, input, result panel and completion mark are "different stages of the same thing" in the user's eyes, use one element changing size, radius and color, rather than hiding one and showing another.
3. **Make room first, then put things in.** For content to be inserted, first let the surrounding elements give way (height growing from 0), then let the content land in this position.
4. **Size changes use clipping or size transitions, not scaling.** Scaling stretches the corners and text out of shape; to collapse a region into a circle or a line, use `clip-path: inset(... round ...)` or transition width and height directly (for small elements).
5. **Leaving retraces the way back, and faster.** Collapse in reverse order of expansion: first shorter then narrower, with color changes waiting until the shape has finished collapsing.

When checking, ask of every frame in the frame sheet: where was each thing in this frame in the previous frame? Whatever cannot be answered is something "swapped" in and must be changed to "morphed". The three seams of a one take (scale pass-through, occlusion transition, shape matching) and the freeze-frame reading rule are in [principles.md](principles.md#scroll-narrative-and-material-based-entrances).

## Search: button grows into an input, then a results panel

- **Purpose**: origin and guidance. From tapping the search button to picking a result that updates the hero image, it is always that surface at the top right growing wider, taller and collapsing, and the selected thumbnail flies straight to the hero slot and grows into the large image.
- **Feel**: the surface width, height and radius expansion, the magnifier slide and the result rows surfacing use `glide`; the highlight slider moving uses `snap`; the thumbnail flying to the hero uses `flow`; collapse first shorter (`200ms --ease-exit`) then narrower after a `90ms` delay (`240ms --ease-exit`).
- **How**: the top-right `.surface` is anchored at `right: 18px; top: 47px` and starts as a `36×36` round button with radius `18px`. Step one opens the input (`data-field="true"`): the same `.surface` stretches left to `300px`, the magnifier `.lens` slides to the left, and the input area fades in `120ms` later; size changes transition width, height and radius directly (collapsing into a circle or expanding a panel needs width and height or `clip-path`; `scale` would stretch the corners square). Step two shows results (`data-open="true"`): the same `.surface` grows downward to `228px`, the radius becomes `14px`, the background turns white and a shadow appears, the divider `.rule` is drawn from the center outward, the result rows land one by one from the input's bottom edge at `35ms` intervals, a `#faf8f1` paper-colored scrim `.dim` (`opacity: 0.55`) over the base page pushes it back as a whole, and the current item's background is an independent slider `.hl`. Step three selects a result: the thumbnail flies with `flip()` to the page's `.hero` position and grows into the hero image, while the panel is set `data-closing="true"` and in reverse order collapses first shorter then narrower back to the round button.
- **Code**: 

```html
<div class="win-search" id="scene-search" data-field="false" data-open="false" data-closing="false">
  <div class="ws-top"><b>Asset library</b><small>128 works</small><button class="ws-demo-btn" type="button">Demo search one take</button></div>
  <div class="ws-content">
    <div class="ws-hero"><div class="img" style="background:linear-gradient(135deg,#5f7f6c,#22302a)"></div><span class="cap">Misty morning pond</span></div>
    <div class="ws-grid">
      <i style="background:linear-gradient(135deg,#7d9483,#31453b)"></i>
      <i style="background:linear-gradient(135deg,#a39887,#4a443b)"></i>
      <i style="background:linear-gradient(135deg,#6b7f82,#29383a)"></i>
      <i style="background:linear-gradient(135deg,#8d7e6a,#3d352b)"></i>
    </div>
  </div>
  <div class="ws-dim"></div>
  <div class="ws-surface">
    <span class="ws-lens"><svg viewBox="0 0 18 18"><circle cx="7.5" cy="7.5" r="5.2"/><path d="m11.5 11.5 4 4"/></svg></span>
    <div class="ws-field"><span class="q"></span><span class="caret"></span><span class="ph">Search assets</span></div>
    <span class="ws-rule"></span>
    <span class="ws-hl"></span>
    <div class="ws-results">
      <div class="ws-row" data-idx="0"><i style="background:linear-gradient(135deg,#5f7f6c,#22302a)"></i><b>Misty morning pond</b><small>Oil painting · Landscape</small></div>
      <div class="ws-row" data-idx="1"><i style="background:linear-gradient(135deg,#4b606e,#1f2b33)"></i><b>Dusk ferry crossing</b><small>Oil painting · Waterfront</small></div>
      <div class="ws-row" data-idx="2"><i style="background:linear-gradient(135deg,#7d9483,#31453b)"></i><b>Water lily surface</b><small>Oil painting · Detail</small></div>
    </div>
  </div>
  <span class="ws-fly" aria-hidden="true"></span>
</div>
```

```css
.win-search { position: relative; width: 360px; height: 270px; border-radius: 12px; overflow: hidden; background: #fff; border: 1px solid #e6e3da; }
.ws-top { height: 48px; display: flex; align-items: center; gap: 8px; padding: 0 16px; border-bottom: 1px solid #efede6; }
.ws-top b { font: 600 15px/1 "Songti SC", Georgia, serif; }
.ws-top small { color: #8a918b; font-size: 12px; }
.ws-demo-btn { position: absolute; left: 16px; bottom: 10px; z-index: 7; padding: 5px 10px; border: 0; border-radius: 999px; background: #1f2a24; color: #fff; font: inherit; font-size: 11px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ws-demo-btn:active { scale: 0.96; }
.ws-content { padding: 14px 16px; }
.ws-hero { position: relative; height: 118px; border-radius: 10px; overflow: hidden; background: #efede6; }
.ws-hero .img { position: absolute; inset: 0; }
.ws-hero .cap { position: absolute; left: 10px; bottom: 10px; padding: 3px 9px; border-radius: 999px; background: rgba(255,255,255,.9); font-size: 11px; font-weight: 600; }
.ws-grid { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; margin-top: 10px; }
.ws-grid i { height: 48px; border-radius: 7px; }
.ws-dim { position: absolute; inset: 48px 0 0 0; background: #faf8f1; opacity: 0; pointer-events: none; transition: opacity 220ms var(--ease-out); }
.win-search[data-open="true"] .ws-dim { opacity: .58; }
.ws-surface { position: absolute; z-index: 5; right: 14px; top: 6px; width: 36px; height: 36px; border-radius: 18px; background: #f2f1ec; overflow: hidden; cursor: pointer; transition: width var(--spring-glide-duration) var(--spring-glide), height var(--spring-glide-duration) var(--spring-glide), border-radius var(--spring-glide-duration) var(--spring-glide), background-color 200ms var(--ease-out), box-shadow 240ms var(--ease-out); }
.win-search[data-field="true"] .ws-surface { width: 250px; }
.win-search[data-open="true"] .ws-surface { height: 180px; border-radius: 14px; background: #fff; box-shadow: 0 0 0 1px rgba(31,41,38,.08), 0 18px 36px -16px rgba(25,32,28,.38); }
.ws-lens { position: absolute; left: 9px; top: 9px; width: 18px; height: 18px; transition: translate var(--spring-glide-duration) var(--spring-glide); }
.win-search[data-field="true"] .ws-lens { translate: 4px 0; }
.ws-lens svg { width: 18px; height: 18px; fill: none; stroke: #1f2a24; stroke-width: 1.8; stroke-linecap: round; }
.ws-field { position: absolute; left: 36px; right: 12px; top: 0; height: 36px; display: flex; align-items: center; font-size: 13px; white-space: nowrap; opacity: 0; transition: opacity 160ms var(--ease-out); }
.win-search[data-field="true"] .ws-field { opacity: 1; transition-delay: 120ms; }
.ws-field .ph { color: #a3a9a2; }
.ws-field .caret { width: 1.5px; height: 15px; margin-left: 1px; background: #3e5a4b; }
.ws-rule { position: absolute; left: 10px; right: 10px; top: 36px; height: 1px; background: #efede6; scale: 0 1; transition: scale 260ms var(--ease-out); }
.win-search[data-open="true"] .ws-rule { scale: 1 1; }
.ws-results { position: absolute; left: 6px; right: 6px; top: 42px; }
.ws-row { position: relative; display: flex; align-items: center; gap: 8px; height: 42px; padding: 0 8px; border-radius: 9px; opacity: 0; translate: 0 -10px; transition: opacity 200ms var(--ease-out), translate var(--spring-glide-duration) var(--spring-glide); }
.ws-row i { width: 28px; height: 28px; border-radius: 6px; flex-shrink: 0; }
.ws-row b { font-size: 12.5px; font-weight: 500; }
.ws-row small { margin-left: auto; color: #a3a9a2; font-size: 11px; }
.win-search[data-open="true"] .ws-row { opacity: 1; translate: 0 0; }
.win-search[data-open="true"] .ws-row:nth-child(2) { transition-delay: 35ms; }
.win-search[data-open="true"] .ws-row:nth-child(3) { transition-delay: 70ms; }
.ws-hl { position: absolute; left: 6px; right: 6px; top: 42px; height: 42px; border-radius: 9px; background: #f2f1ec; opacity: 0; translate: 0 calc(var(--i, 0) * 42px); transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 160ms var(--ease-out); }
.win-search[data-open="true"] .ws-hl { opacity: 1; }
.win-search[data-closing="true"] .ws-surface { transition: height 200ms var(--ease-exit), width 240ms var(--ease-exit) 90ms, border-radius 200ms var(--ease-exit), background-color 140ms var(--ease-out) 190ms, box-shadow 160ms var(--ease-out); }
.win-search[data-closing="true"] .ws-row, .win-search[data-closing="true"] .ws-hl { transition: opacity 100ms var(--ease-exit), translate 140ms var(--ease-exit); transition-delay: 0ms !important; }
.win-search[data-closing="true"] .ws-field { transition-delay: 0ms; transition-duration: 100ms; }
.ws-fly { position: absolute; z-index: 9; left: 0; top: 0; border-radius: 10px; pointer-events: none; opacity: 0; }
@media (prefers-reduced-motion: reduce) { .ws-surface, .ws-lens, .ws-row, .ws-hl, .ws-rule { transition-property: opacity, background-color !important; } }
```

```js
import { enter, flip, play, reduced } from "./motion-kit.js";

document.querySelectorAll('.win-search').forEach((root) => {
  const q = root.querySelector('.q'), ph = root.querySelector('.ph');
  const hero = root.querySelector('.ws-hero'), heroImg = root.querySelector('.ws-hero .img'), heroCap = root.querySelector('.ws-hero .cap');
  const fly = root.querySelector('.ws-fly');

  function flyToHero(row) {
    const thumb = row.querySelector('i');
    const src = thumb.style.background;
    if (reduced()) {
      heroImg.style.background = src;
      heroCap.textContent = row.querySelector('b').textContent;
      return;
    }
    const winR = root.getBoundingClientRect(), from = thumb.getBoundingClientRect(), to = hero.getBoundingClientRect();
    fly.style.background = src;
    fly.style.opacity = '1';
    play(fly, [
      { left: `${from.left - winR.left}px`, top: `${from.top - winR.top}px`, width: `${from.width}px`, height: `${from.height}px`, borderRadius: '6px' },
      { left: `${to.left - winR.left}px`, top: `${to.top - winR.top}px`, width: `${to.width}px`, height: `${to.height}px`, borderRadius: '10px' },
    ], { feel: 'flow' }).then(() => {
      heroImg.style.background = src;
      heroCap.textContent = row.querySelector('b').textContent;
      enter(heroCap, { from: 'up', distance: 6, feel: 'out' });
      play(fly, [{ opacity: 1 }, { opacity: 0 }], { duration: 120 });
    });
  }

  function runSequence() {
    if (root.dataset.open === 'true') {
      const row = root.querySelector('.ws-row:nth-child(2)');
      root.style.setProperty('--i', '1');
      flyToHero(row);
      root.dataset.closing = 'true';
      root.dataset.open = 'false';
      setTimeout(() => { root.dataset.field = 'false'; }, 110);
      setTimeout(() => { root.dataset.closing = 'false'; q.textContent = ''; ph.style.display = ''; root.style.setProperty('--i', '0'); }, 420);
      return;
    }
    root.dataset.closing = 'false';
    root.dataset.field = 'true';
    setTimeout(() => {
      ph.style.display = 'none';
      q.textContent = 'Oil painting';
      root.dataset.open = 'true';
    }, 180);
  }

  root.querySelector('.ws-demo-btn').addEventListener('click', runSequence);
  root.querySelector('.ws-surface').addEventListener('click', runSequence);
});
```

- **Common mistakes**: after the search button is tapped, setting the button `display: none` and fading in an input out of nowhere beside it, then after typing fading in a separate dropdown out of nowhere; collapsing the panel with `scale` so the corners are stretched into flat square corners.
- **Reduced motion**: the surface size switches directly into place, keeping only opacity and background color changes; selecting a result replaces the hero image directly.
- **Check**: `--action "click:.ws-demo-btn" --action "click:.ws-demo-btn"`. In the frames every element of every frame can find its origin in the previous frame: the round button stretches left into the input and downward into the result panel, the selected thumbnail enlarges continuously and lands in the hero image, and the panel first shortens then narrows back to the round button.

## Upload: file block lands as a row, progress bar shrinks to a check

- **Purpose**: origin and feedback. The dragged-in file block morphs itself into the newly cleared row of the list, the row's base color is the progress bar, and once full the same color block collapses rightward into a circle and draws a check mark.
- **Feel**: the list clearing an empty row, the file block morphing into place and the full-width base color collapsing into a circle all use `glide`; the completion ring's light bounce uses `pop`; the percentage and completion message relay up and down with `out` / `exit`.
- **How**: when a file is dragged in, a dashed frame lights up at the list edge (`data-over="true"`); after release (`data-landed="true"`) the top `.slot` first uses `grid-template-rows: 0fr → 1fr` so the files below make room, and the dragged file block `.chip` interpolates width, height, radius and coordinates directly from a floating card with a `-3deg` tilt into the new row. The new row's light green base `.fill` is the progress bar (`scale: 0 1 → 1 1` at non-constant speed). At `100%`, **collapse into a circle with `clip-path: inset(top right bottom left round radius)`; `scale` would stretch the corners square**: first fix `.fill` at full width `scale: 1 1`, then use `clip-path` to crop from the whole row down to the position of the status circle at the right end and deepen it to `#3e5a4b`, then draw the check inside the circle, the percentage exits upward and "2.4 MB · just now" fills in from below.
- **Code**: 

```html
<div class="win-upload" id="scene-upload" data-over="false" data-landed="false">
  <div class="wu-top"><b>Drafts</b><small>4 files</small><button class="wu-btn" type="button">Drag in and upload a file</button></div>
  <div class="wu-list">
    <span class="wu-drop"></span>
    <div class="wu-slot"><div>
      <div class="wu-row new">
        <span class="fill"></span>
        <span class="thumb" style="background:linear-gradient(135deg,#5f7f6c,#22302a)"></span>
        <span class="name"><b>misty-pond.webp</b><small>Upload to Drafts</small></span>
        <span class="pct">0%</span><span class="done">2.4 MB · just now</span>
        <span class="status"><svg viewBox="0 0 22 22"><circle class="disc" cx="11" cy="11" r="10"/><circle cx="11" cy="11" r="10"/><path d="M6.5 11.3 9.6 14.2 15.5 8"/></svg></span>
      </div>
    </div></div>
    <div class="wu-row"><span class="thumb" style="background:linear-gradient(135deg,#7d9483,#31453b)"></span><span class="name"><b>misty-ewer.webp</b><small>Tuesday</small></span><span class="meta">1.8 MB</span></div>
    <div class="wu-row"><span class="thumb" style="background:linear-gradient(135deg,#a39887,#4a443b)"></span><span class="name"><b>garden-notes.webp</b><small>Last week</small></span><span class="meta">3.1 MB</span></div>
  </div>
  <div class="wu-chip"><span class="thumb"></span><span><b>misty-pond.webp</b><small>2.4 MB</small></span></div>
</div>
```

```css
.win-upload { position: relative; width: 360px; height: 240px; border-radius: 12px; overflow: hidden; background: #fff; border: 1px solid #e6e3da; }
.wu-top { display: flex; align-items: center; gap: 8px; padding: 12px 16px 8px; }
.wu-top b { font: 600 15px/1 "Songti SC", Georgia, serif; }
.wu-top small { color: #8a918b; font-size: 12px; }
.wu-btn { margin-left: auto; padding: 5px 10px; border: 0; border-radius: 999px; background: #1f2a24; color: #fff; font: inherit; font-size: 11px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.wu-btn:active { scale: 0.96; }
.wu-list { position: relative; margin: 0 12px; }
.wu-drop { position: absolute; inset: -4px 0; border-radius: 12px; border: 1.5px dashed transparent; background: transparent; transition: border-color 180ms var(--ease-out), background-color 180ms var(--ease-out); pointer-events: none; }
.win-upload[data-over="true"] .wu-drop { border-color: #9fb3a6; background: rgba(62,90,75,.05); }
.wu-slot { display: grid; grid-template-rows: 0fr; transition: grid-template-rows var(--spring-glide-duration) var(--spring-glide); }
.wu-slot > div { min-height: 0; overflow: hidden; }
.win-upload[data-landed="true"] .wu-slot { grid-template-rows: 1fr; }
.wu-row { position: relative; display: flex; align-items: center; gap: 10px; height: 50px; padding: 0 10px; border-radius: 10px; overflow: hidden; }
.wu-row + .wu-row, .wu-slot + .wu-row { border-top: 1px solid #f2f0ea; }
.wu-row .thumb { position: relative; z-index: 1; width: 32px; height: 32px; border-radius: 7px; flex-shrink: 0; }
.wu-row .name { position: relative; z-index: 1; }
.wu-row .name b { display: block; font-weight: 500; font-size: 12.5px; }
.wu-row .name small { color: #8a918b; font-size: 11px; }
.wu-row .meta { position: relative; z-index: 1; margin-left: auto; color: #8a918b; font-size: 11.5px; font-variant-numeric: tabular-nums; }
.wu-row.new .fill { position: absolute; inset: 0; border-radius: 10px; background: #e6ece6; transform-origin: 0 50%; scale: 0 1; }
.wu-row.new .status { position: relative; z-index: 1; margin-left: auto; width: 22px; height: 22px; }
.wu-row.new .status svg { width: 22px; height: 22px; fill: none; stroke-linecap: round; stroke-linejoin: round; }
.wu-row.new .status circle { stroke: #3e5a4b; stroke-width: 1.8; opacity: 0; transform-origin: center; }
.wu-row.new .status .disc { fill: #3e5a4b; stroke: none; opacity: 0; transform-origin: center; }
.wu-row.new .status path { stroke: #fff; stroke-width: 2; stroke-dasharray: 16; stroke-dashoffset: 16; }
.wu-row.new .pct, .wu-row.new .done { position: absolute; z-index: 1; right: 42px; top: 50%; translate: 0 -50%; font-size: 11.5px; color: #3c4840; font-variant-numeric: tabular-nums; }
.wu-row.new .done { color: #8a918b; opacity: 0; }
.wu-chip { position: absolute; z-index: 8; left: 0; top: 0; display: flex; align-items: center; gap: 8px; width: 180px; height: 46px; padding: 6px 10px 6px 6px; border-radius: 12px; background: #fff; box-shadow: 0 0 0 1px rgba(31,41,38,.08), 0 16px 32px -12px rgba(25,32,28,.42); rotate: -3deg; opacity: 0; pointer-events: none; }
.wu-chip .thumb { width: 32px; height: 32px; border-radius: 7px; background: linear-gradient(135deg,#5f7f6c,#22302a); }
.wu-chip b { font-weight: 500; font-size: 12px; }
.wu-chip small { display: block; color: #8a918b; font-size: 10.5px; }
@media (prefers-reduced-motion: reduce) { .wu-slot { transition: none; } }
```

```js
import { feel, play, reduced } from "./motion-kit.js";

document.querySelectorAll('.win-upload').forEach((root) => {
  const chip = root.querySelector('.wu-chip');
  const row = root.querySelector('.wu-row.new');
  const fill = row.querySelector('.fill'), pct = row.querySelector('.pct'), done = row.querySelector('.done');
  const disc = row.querySelector('.disc'), tick = row.querySelector('.status path'), statusSvg = row.querySelector('.status svg');
  const rel = (el) => { const w = root.getBoundingClientRect(), r = el.getBoundingClientRect(); return { x: r.left - w.left, y: r.top - w.top, w: r.width, h: r.height }; };

  function complete() {
    const s = rel(row.querySelector('.status')), r = rel(row);
    const left = s.x - r.x, top = s.y - r.y;
    const inset = `inset(${top}px ${r.w - left - s.w}px ${r.h - top - s.h}px ${left}px round ${s.w / 2}px)`;
    fill.getAnimations().forEach((a) => a.cancel());
    fill.style.scale = '1 1';
    // collapse into a circle with clip-path; scale would stretch the corners square
    play(fill, [
      { clipPath: 'inset(0px 0px 0px 0px round 10px)', backgroundColor: '#e6ece6' },
      { clipPath: inset, backgroundColor: '#3e5a4b', offset: 0.7 },
      { clipPath: inset, backgroundColor: '#3e5a4b' },
    ], { feel: 'glide', duration: 460 }).then(() => {
      disc.style.opacity = '1';
      play(fill, [{ opacity: 1 }, { opacity: 0 }], { duration: 60 });
      play(statusSvg, [{ transform: 'scale(1)' }, { transform: 'scale(1.12)', offset: 0.4 }, { transform: 'scale(1)' }], { feel: 'pop' });
      tick.animate([{ strokeDashoffset: 16 }, { strokeDashoffset: 0 }], { duration: 260, easing: feel.out.easing, fill: 'forwards' });
    });
    play(pct, [{ opacity: 1, translate: '0 -50%' }, { opacity: 0, translate: '0 -90%' }], { feel: 'exit' });
    play(done, [{ opacity: 0, translate: '0 -10%' }, { opacity: 1, translate: '0 -50%' }], { feel: 'out', duration: 240, delay: 140 });
  }

  function progress() {
    const total = 650;
    fill.animate([{ scale: '0 1' }, { scale: '.46 1', offset: .3 }, { scale: '.54 1', offset: .48 }, { scale: '.92 1', offset: .82 }, { scale: '1 1' }], { duration: total, easing: 'linear', fill: 'forwards' });
    const t0 = performance.now();
    const step = () => {
      const k = Math.min(1, (performance.now() - t0) / total);
      pct.textContent = `${Math.round(k * 100)}%`;
      if (k < 1) row._raf = requestAnimationFrame(step); else complete();
    };
    row._raf = requestAnimationFrame(step);
  }

  root.querySelector('.wu-btn').addEventListener('click', () => {
    cancelAnimationFrame(row._raf);
    root.getAnimations({ subtree: true }).forEach((a) => a.cancel());
    Object.assign(root.dataset, { over: 'true', landed: 'false' });
    disc.style.opacity = '0'; fill.style.opacity = '1'; fill.style.clipPath = 'none'; fill.style.scale = '0 1';
    pct.style.opacity = '1'; done.style.opacity = '0'; pct.textContent = '0%';
    if (reduced()) {
      root.dataset.over = 'false'; root.dataset.landed = 'true';
      disc.style.opacity = '1'; tick.style.strokeDashoffset = '0'; pct.style.opacity = '0'; done.style.opacity = '1';
      return;
    }
    root.dataset.landed = 'true';
    root.dataset.over = 'false';
    setTimeout(() => {
      const target = rel(row);
      row.style.visibility = 'hidden';
      play(chip, [
        { translate: '150px 120px', width: '180px', height: '46px', rotate: '-3deg', borderRadius: '12px', opacity: 1 },
        { translate: `${target.x}px ${target.y}px`, width: `${target.w}px`, height: `${target.h}px`, rotate: '0deg', borderRadius: '10px', opacity: 1 },
      ], { feel: 'glide' }).then(() => {
        row.style.visibility = '';
        play(chip, [{ opacity: 1 }, { opacity: 0 }], { duration: 80 });
        progress();
      });
    }, 90);
  });
});
```

- **Common mistakes**: the floating file block vanishing right after release and a row being rammed in at the top of the list; after the progress bar fills, hiding it and fading a green check in out of nowhere at the right; shrinking the whole row's progress bar into a right-end dot with `scaleX`, squeezing the corners square.
- **Reduced motion**: the list expands the new row directly and shows the completion circle mark and "2.4 MB · just now", without the drag landing or the clip collapse.
- **Check**: `--action "click:.wu-btn"`, with `--timeline 1600@.win-upload` for the frame sheet. The list first makes an empty slot downward, the floating card lands into a row, the light green progress base fills and then collapses from left to right with a circular clip into the right-end circle mark, and the check is drawn right after.

## Scroll-driven shopping one take

- **Purpose**: origin and brand. Scrolling pushes one camera shot from picking an object in a product list, enlarging it into detail, tucking it into a sliding-in shopping bag, to the checkout button growing into the completion page, with no cut throughout and rewindable at any time.
- **Feel**: scroll progress follows with `0.16` inertia; each chapter segment interpolates with cubic ease-in-out `ease(t)` and cubic ease-out `out(t)`.
- **How**: outer `420vh`, inner `sticky` stage `1040×620` (scaled proportionally to the viewport). Progress `p` has four scenes: `0–0.18` the selected item rises `8px` and deepens its shadow; `0.18–0.40` the float image interpolates from grid slot `K0` up to the detail large image `K1` (radius `8px → 12px`), the other products move down and fade staggered by their distance from the selected item, and the detail text on the right slides in from `24px` in turn; `0.46–0.70` the add button presses lightly, the `#faf8f1` paper scrim is pushed to `0.72` so the detail retreats as a whole, the bag drawer on the right slides in, and at the same time the float image shrinks into a circle along an upward-arching sine arc of `70px` from `K1` and flies into the thumbnail `K2` in the drawer, and the bag badge bounces to `1.25` times on arrival and turns from `1` to `2`; `0.76–0.97` the completion page grows from the checkout button `CO` to the full screen with `clip-path: inset(...)`, and the ring and check are drawn with `stroke-dashoffset`.
- **Code**: 

```html
<section class="ot" id="onetake">
  <div class="ot-sticky">
    <div class="ot-frame">
      <div class="ot-screen">
        <div class="ot-top"><span class="ot-brand">Dusk Objects</span><nav class="ot-nav"><span>New</span><span>Vessels</span><span>Tea ware</span></nav>
          <span class="ot-bag"><svg viewBox="0 0 20 20"><path d="M4 7h12l-1 10H5L4 7Z"/><path d="M7.5 7V5.5a2.5 2.5 0 0 1 5 0V7"/></svg><span class="ot-badge">1</span></span></div>
        <div class="ot-grid">
          <div class="ot-item"><div class="img" style="background:#d6d3c9"></div><h5>Dusk vase</h5><p>¥ 320</p></div>
          <div class="ot-item is-pick"><div class="img" id="k0"></div><h5>Misty-green ewer</h5><p>¥ 268</p></div>
          <div class="ot-item"><div class="img" style="background:#cbd2c9"></div><h5>Handmade teacup</h5><p>¥ 128</p></div>
          <div class="ot-item"><div class="img" style="background:#ddd8ce"></div><h5>Studio dish</h5><p>¥ 96</p></div>
          <div class="ot-item"><div class="img" style="background:#c7cfc8"></div><h5>Morning mist pitcher</h5><p>¥ 158</p></div>
          <div class="ot-item"><div class="img" style="background:#d2cec4"></div><h5>Pondside flower vessel</h5><p>¥ 240</p></div>
        </div>
        <div class="ot-detail"><span class="cat">Tea ware · Handmade</span><h3>Misty-green ewer</h3><p class="desc">Hand-thrown, celadon glaze, the body keeps the flow marks of the kiln fire. 480ml, good for two or three people sipping slowly.</p><p class="price">¥ 268</p><button class="add" type="button">Add to bag</button></div>
        <div class="ot-scrim" aria-hidden="true"></div>
        <aside class="ot-drawer"><h4>Shopping bag</h4><div class="ot-row"><span class="thumb" id="k2"></span><span><b>Misty-green ewer</b><small>× 1</small></span><span class="p">¥ 268</span></div>
          <div class="ot-total"><span>Total</span><b>¥ 268</b></div><button class="ot-checkout" type="button">Check out</button></aside>
        <div class="ot-done"><div><svg viewBox="0 0 80 80"><circle cx="40" cy="40" r="35"/><path d="M25 41 35 51 56 30"/></svg><h3>Order submitted</h3><p>Expected within three days</p></div></div>
        <span class="ot-float" aria-hidden="true"></span>
      </div>
      <div class="ot-caption" aria-live="polite"><span>Pick one in the list</span><span>It enlarges into detail</span><span>Tuck into the bag</span><span>All the way to order complete</span></div>
    </div>
  </div>
</section>
```

```css
.ot { position: relative; height: 420vh; }
.ot-sticky { position: sticky; top: 0; height: 100vh; display: grid; place-items: center; overflow: hidden; }
.ot-frame { position: relative; width: 1040px; height: 620px; transform-origin: center; }
.ot-screen { position: absolute; inset: 0; overflow: hidden; border-radius: 14px; background: #fff; box-shadow: 0 2px 6px rgba(31,41,38,.06), 0 40px 90px -40px rgba(31,41,38,.5); }
.ot-caption { position: absolute; left: 0; right: 0; bottom: -64px; height: 30px; text-align: center; font: 500 22px/30px "Songti SC", "STSong", Georgia, serif; color: #1f2a24; }
.ot-caption span { position: absolute; inset: 0; opacity: 0; }
.ot-top { position: absolute; left: 0; right: 0; top: 0; height: 56px; display: flex; align-items: center; gap: 26px; padding: 0 28px; border-bottom: 1px solid #efede6; background: #fff; z-index: 3; }
.ot-brand { font: 500 17px/1 "Songti SC", "STSong", Georgia, serif; }
.ot-nav { display: flex; gap: 18px; font-size: 13px; color: #8a918b; }
.ot-bag { position: relative; margin-left: auto; width: 26px; height: 26px; display: grid; place-items: center; }
.ot-bag svg { width: 20px; height: 20px; fill: none; stroke: #1f2a24; stroke-width: 1.6; stroke-linejoin: round; }
.ot-badge { position: absolute; top: -4px; right: -7px; width: 16px; height: 16px; border-radius: 50%; background: #3e5a4b; color: #fff; font-size: 10px; font-weight: 600; line-height: 16px; text-align: center; }
.ot-grid { position: absolute; left: 28px; right: 28px; top: 84px; display: grid; grid-template-columns: repeat(3, 1fr); gap: 34px 28px; }
.ot-item .img { height: 176px; border-radius: 8px; background-size: cover; background-position: center; }
.ot-item h5 { margin: 12px 0 2px; font: 500 16px/1.3 "Songti SC", "STSong", Georgia, serif; }
.ot-item p { margin: 0; font-size: 13px; color: #8a918b; }
.ot-item.is-pick .img { visibility: hidden; }
.ot-detail { position: absolute; left: 560px; top: 120px; width: 420px; }
.ot-detail .cat { font-size: 12px; color: #8a918b; letter-spacing: .06em; }
.ot-detail h3 { margin: 8px 0 0; font: 500 38px/1.15 "Songti SC", "STSong", Georgia, serif; letter-spacing: -.01em; }
.ot-detail .desc { margin: 16px 0 0; color: #3c4840; line-height: 1.8; }
.ot-detail .price { margin: 22px 0 0; font-size: 22px; font-weight: 600; font-variant-numeric: tabular-nums; }
.ot-detail .add { display: block; width: 100%; height: 48px; margin-top: 28px; border: 0; border-radius: 999px; background: #22302a; color: #faf8f1; font-size: 15px; }
.ot-scrim { position: absolute; inset: 56px 0 0 0; z-index: 4; background: #faf8f1; opacity: 0; pointer-events: none; }
.ot-drawer { position: absolute; top: 56px; right: 0; bottom: 0; width: 360px; padding: 26px 26px 24px; background: #fff; box-shadow: -24px 0 50px -30px rgba(31,41,38,.35); border-left: 1px solid #efede6; display: flex; flex-direction: column; z-index: 5; }
.ot-drawer h4 { margin: 0 0 18px; font: 500 20px/1.2 "Songti SC", "STSong", Georgia, serif; }
.ot-row { display: flex; align-items: center; gap: 14px; padding-bottom: 18px; border-bottom: 1px solid #efede6; }
.ot-row .thumb { width: 58px; height: 58px; border-radius: 50%; }
.ot-row b { display: block; font-weight: 600; font-size: 14px; }
.ot-row small { color: #8a918b; font-size: 12px; }
.ot-row .p { margin-left: auto; font-weight: 600; font-variant-numeric: tabular-nums; }
.ot-total { margin-top: auto; display: flex; justify-content: space-between; font-size: 14px; color: #3c4840; }
.ot-total b { color: #1f2a24; font-size: 18px; }
.ot-checkout { position: relative; height: 48px; margin-top: 16px; border: 0; border-radius: 999px; background: #3e5a4b; color: #fff; font-size: 15px; }
.ot-done { position: absolute; inset: 0; z-index: 7; background: #3e5a4b; color: #f6f8f4; display: grid; place-items: center; text-align: center; }
.ot-done svg { width: 74px; height: 74px; fill: none; stroke: #f6f8f4; stroke-width: 3; stroke-linecap: round; stroke-linejoin: round; }
.ot-done circle { stroke-dasharray: 220; }
.ot-done path { stroke-dasharray: 60; }
.ot-done h3 { margin: 18px 0 6px; font: 500 34px/1.2 "Songti SC", "STSong", Georgia, serif; }
.ot-done p { margin: 0; opacity: .8; }
.ot-float { position: absolute; z-index: 6; left: 0; top: 0; background: linear-gradient(135deg, #5f7f6c, #22302a); will-change: left, top, width, height; }
@media (prefers-reduced-motion: reduce) { .ot { height: auto; } .ot-sticky { position: static; height: auto; padding: 40px 0 120px; } }
```

```js
import { scrub, segment as seg, ease, lerp, lerpRect } from "./motion-kit.js";

const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
const out = (t) => 1 - Math.pow(1 - t, 3);

const section = document.getElementById('onetake');
const frame = section.querySelector('.ot-frame');
const screen = section.querySelector('.ot-screen');
const $ = (s) => screen.querySelector(s);
const float = $('.ot-float');
const items = [...screen.querySelectorAll('.ot-item')];
const pick = $('.ot-item.is-pick');
const detailParts = [...$('.ot-detail').children];
const drawer = $('.ot-drawer');
const addBtn = $('.add');
const checkout = $('.ot-checkout');
const done = $('.ot-done');
const doneParts = { circle: done.querySelector('circle'), tick: done.querySelector('path'), h: done.querySelector('h3'), p: done.querySelector('p') };
const captions = [...section.querySelectorAll('.ot-caption span')];
const badge = $('.ot-badge');

let K0, K1, K2, CO, lastP = 0;
function rectOf(el) {
  const s = screen.getBoundingClientRect(), r = el.getBoundingClientRect(), k = s.width / screen.offsetWidth;
  return { x: (r.left - s.left) / k, y: (r.top - s.top) / k, w: r.width / k, h: r.height / k };
}
function measure() {
  drawer.style.transform = 'none';
  K0 = rectOf(document.getElementById('k0'));
  K1 = { x: 28, y: 84, w: 496, h: 508 };
  K2 = rectOf(document.getElementById('k2'));
  CO = rectOf(checkout);
  const scale = Math.min(1, (innerWidth - 32) / 1040, (innerHeight - 140) / 620);
  frame.style.transform = `scale(${scale})`;
}

function render(p) {
  lastP = p;
  const lift = ease(seg(p, .06, .16)), toDetail = ease(seg(p, .18, .40));
  const press = seg(p, .46, .52), toBag = ease(seg(p, .52, .70)), drawerIn = out(seg(p, .50, .64));
  const expand = ease(seg(p, .76, .90)), tick = out(seg(p, .86, .97));
  let x, y, w, h, radius;
  if (p < .52) {
    ({ x, y, w, h } = lerpRect(K0, K1, toDetail));
    y -= lift * 8 * (1 - toDetail);
    radius = lerp(8, 12, toDetail);
  } else {
    const drawerShift = (1 - drawerIn) * 360, t = toBag;
    x = lerp(K1.x, K2.x + drawerShift, t); y = lerp(K1.y, K2.y, t) - Math.sin(t * Math.PI) * 70;
    w = lerp(K1.w, K2.w, t); h = lerp(K1.h, K2.h, t); radius = lerp(12, K2.w / 2, Math.min(1, t * 1.3));
  }
  Object.assign(float.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px`, borderRadius: `${radius}px`,
    boxShadow: `0 ${lerp(2, 22, lift * (1 - toDetail))}px ${lerp(6, 40, lift * (1 - toDetail))}px -${lerp(0, 16, lift)}px rgba(31,41,38,${.18 + .2 * lift * (1 - toDetail)})` });
  items.forEach((el, i) => {
    if (el === pick) { el.querySelectorAll('h5,p').forEach((t) => (t.style.opacity = 1 - seg(toDetail, 0, .4))); return; }
    const d = Math.abs(i - 1) * .12, t = clamp((toDetail - d) / (1 - d));
    el.style.opacity = 1 - t; el.style.transform = `translateY(${t * 24}px) scale(${1 - t * .04})`;
  });
  detailParts.forEach((el, i) => { const t = out(seg(p, .30 + i * .015, .42 + i * .015)); el.style.opacity = t; el.style.transform = `translateX(${(1 - t) * 24}px)`; });
  addBtn.style.transform = `scale(${1 - .03 * Math.sin(press * Math.PI)})`;
  drawer.style.transform = `translateX(${(1 - drawerIn) * 100}%)`;
  $('.ot-scrim').style.opacity = .72 * drawerIn;
  drawer.style.visibility = drawerIn > 0 ? 'visible' : 'hidden';
  const arrived = seg(toBag, .85, 1);
  badge.style.transform = `scale(${arrived > 0 && arrived < 1 ? 1 + .25 * Math.sin(arrived * Math.PI) : 1})`;
  badge.textContent = toBag > .92 ? '2' : '1';
  const inset = { t: lerp(CO.y, 0, expand), r: lerp(1040 - CO.x - CO.w, 0, expand), b: lerp(620 - CO.y - CO.h, 0, expand), l: lerp(CO.x, 0, expand) };
  done.style.clipPath = `inset(${inset.t}px ${inset.r}px ${inset.b}px ${inset.l}px round ${lerp(24, 14, expand)}px)`;
  done.style.visibility = p > .76 ? 'visible' : 'hidden';
  doneParts.circle.style.strokeDashoffset = 220 * (1 - out(seg(p, .84, .95)));
  doneParts.tick.style.strokeDashoffset = 60 * (1 - tick);
  [doneParts.h, doneParts.p].forEach((el, i) => { const t = out(seg(p, .88 + i * .02, .97 + i * .02)); el.style.opacity = t; el.style.transform = `translateY(${(1 - t) * 10}px)`; });
  float.style.opacity = expand > .6 ? 0 : 1;
  const chapter = p < .18 ? 0 : p < .46 ? 1 : p < .74 ? 2 : 3;
  captions.forEach((c, i) => { c.style.opacity = i === chapter ? 1 : 0; c.style.transform = `translateY(${i === chapter ? 0 : 6}px)`; });
}

measure();
addEventListener('resize', () => { measure(); render(lastP); });
scrub(section, render, { follow: 0.16, still: 0.45 });
```

- **Common mistakes**: placing three different `<img>`s in grid, detail and bag, each fading in and out on its own; flying the image to a fixed end point before the drawer has slid into place so it misses; setting the text behind to `opacity: 0.25` instead of laying a paper-colored scrim.
- **Reduced motion**: drop the `420vh` scroll travel and stop directly on the product-detail key frame at `p = 0.45`.
- **Check**: use `--scroll-film <outer section of the one take>` to capture 12 frames continuously along the scroll travel from start to end, then rewind to the middle and capture 1 frame. In the timeline sheet the same product image enlarges from the grid into detail, tucks along an arc into the sliding-in bag, and finally the checkout button expands into the completion page, fully symmetric and reversible when scrolled back.

## Click-driven list to detail to fullscreen

- **Purpose**: origin and guidance. Tap a list item to enter the detail, then tap the main image to fill the screen for a close look; every step is relayed continuously by the same main-visual container, and tapping back retraces to the previous level.
- **Feel**: the main image morph and the background retreat use `glide`; the description fades in `50ms` late with `200ms --ease-out`; the back collapse uses `220ms --ease-exit`.
- **How**: the stage has three states `data-stage="list | detail | full"`. Measure in advance the coordinates and width and height of the main image in the list thumbnail slot `S0`, the detail left main-image slot `S1` and the full-screen frame slot `S2`, and use the same `.ct-float` node to interpolate `translate`, `scale` (or an unscaled rectangle) and radius (`8px → 10px → 0px`) by the current `data-stage`. From list to detail, the other list items retreat downward and the detail column slides in from the right; from detail to full screen, the paper scrim covers the detail text, and "Exit full screen" and a local glaze annotation appear at the top.
- **Code**: 

```html
<div class="click-take" data-stage="list">
  <div class="ct-stage">
    <div class="ct-float" aria-hidden="true"></div>
    <div class="ct-list">
      <div class="ct-row is-pick"><span class="ct-slot" id="ct-s0"></span><div><b>Celadon ewer · Misty green</b><small>Song-style hand-thrown · 480ml</small></div></div>
      <div class="ct-row"><span class="ct-slot alt"></span><div><b>White porcelain conical cup</b><small>Plant-ash glaze · 110ml</small></div></div>
    </div>
    <div class="ct-detail">
      <b>Celadon ewer · Misty green</b>
      <p>The spout is short and strong, water starts and stops cleanly, and the glaze gives off a faintly moist haze under side light.</p>
      <span class="ct-tag">Tap the main image on the left for a full-screen close look at the glaze</span>
    </div>
    <div class="ct-full-bar"><span>Full-screen close look · crackle and flow marks on the belly</span></div>
  </div>
  <div class="ct-controls">
    <button class="ct-next" type="button">Next scene</button>
    <button class="ct-prev" type="button">Previous scene</button>
  </div>
</div>
```

```css
.click-take { width: 310px; }
.ct-stage { position: relative; height: 176px; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; overflow: hidden; }
.ct-float { position: absolute; z-index: 4; left: 12px; top: 12px; width: 52px; height: 52px; border-radius: 8px; background: linear-gradient(135deg, #5f7f6c, #1f2a24); transform-origin: top left; translate: 0 0; scale: 1 1; transition: translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide), border-radius var(--spring-glide-duration) var(--spring-glide), box-shadow 220ms var(--ease-out); }
.ct-list { padding: 12px; display: grid; gap: 10px; }
.ct-row { display: flex; align-items: center; gap: 12px; padding: 0; transition: translate 220ms var(--ease-out), opacity 180ms var(--ease-out); }
.ct-row b { display: block; font-size: 13.5px; }
.ct-row small { font-size: 12px; color: #71717a; }
.ct-slot { width: 52px; height: 52px; border-radius: 8px; flex-shrink: 0; }
.ct-slot.alt { background: #d6d3c9; }
.ct-detail { position: absolute; left: 140px; right: 14px; top: 18px; opacity: 0; translate: 16px 0; pointer-events: none; transition: opacity 160ms var(--ease-exit), translate 160ms var(--ease-exit); }
.ct-detail p { margin: 6px 0 8px; font-size: 12px; color: #52525b; line-height: 1.5; }
.ct-tag { font-size: 11px; color: #3e5a4b; }
.ct-full-bar { position: absolute; inset: auto 12px 12px 12px; z-index: 5; padding: 7px 12px; border-radius: 999px; background: rgba(31,42,36,.82); color: #faf8f1; font-size: 12px; opacity: 0; translate: 0 8px; pointer-events: none; transition: opacity 180ms var(--ease-exit), translate 180ms var(--ease-exit); }
.click-take[data-stage="detail"] .ct-float { left: 14px; top: 16px; width: 112px; height: 140px; border-radius: 10px; box-shadow: 0 14px 28px -12px rgba(31,42,36,.35); }
.click-take[data-stage="detail"] .ct-row.is-pick div { opacity: 0; }
.click-take[data-stage="detail"] .ct-row:not(.is-pick) { translate: 0 18px; opacity: 0; }
.click-take[data-stage="detail"] .ct-detail { opacity: 1; translate: 0 0; pointer-events: auto; transition: opacity 220ms 50ms var(--ease-out), translate var(--spring-glide-duration) 50ms var(--spring-glide); }
.click-take[data-stage="full"] .ct-float { left: 0; top: 0; width: 310px; height: 176px; border-radius: 0px; }
.click-take[data-stage="full"] .ct-row { opacity: 0; }
.click-take[data-stage="full"] .ct-detail { opacity: 0; translate: 10px 0; }
.click-take[data-stage="full"] .ct-full-bar { opacity: 1; translate: 0 0; transition: opacity 220ms 70ms var(--ease-out), translate var(--spring-glide-duration) 70ms var(--spring-glide); }
.ct-controls { display: flex; gap: 8px; }
.ct-next, .ct-prev { padding: 7px 13px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ct-prev { background: #e4e4e7; color: #18181b; }
.ct-next:active, .ct-prev:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ct-float, .ct-row, .ct-detail, .ct-full-bar { transition: none; } }
```

```js
import { measure, flip } from "./motion-kit.js";

document.querySelectorAll('.click-take').forEach((box) => {
  const order = ['list', 'detail', 'full'];
  const float = box.querySelector('.ct-float');
  const go = (delta) => {
    const i = order.indexOf(box.dataset.stage);
    const next = order[Math.min(2, Math.max(0, i + delta))];
    if (next === box.dataset.stage) return;
    const first = measure(float);
    box.dataset.stage = next;
    flip(float, first, { feel: 'glide' });
  };
  box.querySelector('.ct-next').addEventListener('click', () => go(1));
  box.querySelector('.ct-prev').addEventListener('click', () => go(-1));
});
```

- **Common mistakes**: a popup for list to detail and then a second Lightbox scrim for detail to full screen, two black layers stacked; jumping straight back to the list on back, skipping the detail middle state.
- **Reduced motion**: on click advance or rewind, the main image and each stage's description switch into place directly, with no continuous scale transition.
- **Check**: `--action "click:.ct-next" --action "click:.ct-next" --action "click:.ct-prev"`. In the frames the same celadon main image first enlarges from the list cell to the detail left column, the second click continues to fill the whole stage and shows the bottom caption, and the rewind retreats exactly into the detail left column.

## Cross-page view transition one take

- **Purpose**: origin. Across routes or pages, let the tapped cover and title fly straight to the main-visual slot of the new page, removing the disjointed feel of a page refresh or hard route cut.
- **Feel**: the shared main image morph uses `flow` (or `380ms --ease-out`); the old page's non-shared background leaves with `180ms --ease-exit`, and the new page body slides in `60ms` late.
- **How**: give the cover image and title that represent the same object on the two screens the same pair of `view-transition-name` (such as `vt-vessel-cover`, `vt-vessel-title`), and fix the persistent top bar as `vt-header`. For same-page route switching call `document.startViewTransition(() => updateDOM())`, and for multi-page same-origin navigation declare `@view-transition { navigation: auto; }` in CSS. **Fallback when unsupported**: first check `'startViewTransition' in document && !matchMedia('(prefers-reduced-motion: reduce)').matches`; when unsupported, same-page switching goes directly through a shared container class transition (the protagonist moves and scales + the rest fades in and out), and cross-page lets the browser's native navigation through, never intercepting links to wait on a slow blank screen.
- **Code**: 

```html
<div class="vt-onetake" data-route="catalog">
  <header class="vt-top"><span>Dusk Objects</span><span class="vt-path">/ Vessel directory</span></header>
  <div class="vt-body">
    <div class="vt-hero-media"></div>
    <div class="vt-copy">
      <strong class="vt-title">Misty-green ewer · No. 04</strong>
      <p class="vt-sub">Directory summary: tap to enter the item page, with the cover and title carried across both pages.</p>
      <p class="vt-full-desc">Item detail: a dense, firm body, a glaze like distant mountains after rain, paired with a hand-thrown pitcher and two small cups from the same kiln.</p>
    </div>
  </div>
  <button class="vt-jump" type="button">Go to item page →</button>
</div>
```

```css
@view-transition { navigation: auto; }
::view-transition-group(vt-vessel-cover), ::view-transition-group(vt-vessel-title) {
  animation-duration: 420ms;
  animation-timing-function: cubic-bezier(0.23, 1, 0.32, 1);
}
.vt-onetake { width: 310px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 14px; background: #fff; overflow: hidden; }
.vt-top { display: flex; justify-content: space-between; padding-bottom: 10px; margin-bottom: 12px; border-bottom: 1px solid #efede6; font-size: 12.5px; color: #71717a; view-transition-name: vt-header; }
.vt-body { position: relative; min-height: 118px; margin-bottom: 10px; }
.vt-hero-media { width: 64px; height: 64px; border-radius: 8px; background: linear-gradient(135deg, #3e5a4b, #1f2a24); transform-origin: top left; translate: 0 0; scale: 1 1; view-transition-name: vt-vessel-cover; transition: translate var(--spring-flow-duration) var(--spring-flow), scale var(--spring-flow-duration) var(--spring-flow); }
.vt-copy { position: absolute; left: 78px; right: 0; top: 0; translate: 0 0; transition: translate var(--spring-flow-duration) var(--spring-flow); }
.vt-title { display: block; font-size: 14px; view-transition-name: vt-vessel-title; }
.vt-sub, .vt-full-desc { margin: 6px 0 0; font-size: 12px; color: #52525b; line-height: 1.5; transition: opacity 180ms var(--ease-out), translate 220ms var(--ease-out); }
.vt-full-desc { position: absolute; left: 0; right: 0; top: 24px; opacity: 0; translate: 0 8px; pointer-events: none; }
.vt-onetake[data-route="item"] .vt-hero-media { translate: 0 0; scale: 1.5 1.75; }
.vt-onetake[data-route="item"] .vt-copy { translate: 34px 0; }
.vt-onetake[data-route="item"] .vt-sub { opacity: 0; translate: 0 -6px; pointer-events: none; }
.vt-onetake[data-route="item"] .vt-full-desc { opacity: 1; translate: 0 0; transition-delay: 50ms; }
.vt-jump { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.vt-jump:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) {
  @view-transition { navigation: none; }
  .vt-hero-media, .vt-copy, .vt-sub, .vt-full-desc { translate: 0 0 !important; scale: 1 1 !important; transition: none; }
  .vt-onetake[data-route="item"] .vt-copy { left: 78px; }
}
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.vt-onetake').forEach((box) => {
  const btn = box.querySelector('.vt-jump');
  const path = box.querySelector('.vt-path');
  btn.addEventListener('click', () => {
    const toItem = box.dataset.route !== 'item';
    const apply = () => {
      box.dataset.route = toItem ? 'item' : 'catalog';
      path.textContent = toItem ? '/ Misty-green ewer' : '/ Vessel directory';
      btn.textContent = toItem ? '← Back to vessel directory' : 'Go to item page →';
    };
    if ('startViewTransition' in document && !reduced()) {
      document.startViewTransition(apply);
    } else {
      apply();
    }
  });
});
```

- **Common mistakes**: attaching the same `view-transition-name` to 20 cards in a list at once, so the browser reports a duplicate-name error and abandons the transition; using `setTimeout` to black out the whole page for 500ms in a browser without View Transitions to fake a transition.
- **Reduced motion**: turn off `@view-transition` and `startViewTransition`, switching the target route content directly.
- **Check**: `--action "click:.vt-jump" --action "click:.vt-jump"`. In the frames the top bar stays still, the cover and title of the vessel on the left morph continuously toward the item page slot, and on tapping back retrace to the directory.
