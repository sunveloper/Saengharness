# Scroll narrative and pinned stage motion

Main entry: [patterns.md](patterns.md). Cards dedicated to scroll-driven narrative on landing, brand and product launch pages; all are built on `scrub`, `segment`, `ease`, `lerp`, `flip` and `morphClip` from [assets/motion-kit.js](../assets/motion-kit.js), supporting stopping at any time, reverse playback when scrolling back, and a static still frame under "reduce motion".

## Contents

- [Pinned segments](#pinned-segments)
- [Horizontal scroll](#horizontal-scroll)
- [Image sequence](#image-sequence)
- [Text revealed by scroll](#text-revealed-by-scroll)
- [Parallax layers](#parallax-layers)
- [Grid expand](#grid-expand)

## Pinned segments

- **Purpose**: guidance and origin. Stick one screen of stage to the center of the viewport and, driven by scroll progress, complete "perspective display straightens → small window expands into the main stage → parameters surface", so users see the whole product in one continuous shot.
- **When to use / when not to**: for the main narrative of a product launch page or flagship feature chapter (at most 1 segment per page); never pin the scroll on docs, articles, back-office workbenches or form pages.
- **Feel and exact values**: outer travel `220vh`, inner `position: sticky; top: 0`; `scrub` inertia factor `follow: 0.18`; first segment `p ∈ [0, 0.5]` the container straightens from `rotateX(16deg) scale(0.86)` to `0deg` and `1`, second segment `p ∈ [0.35, 0.85]` the media window expands from `clip-path: inset(12% 14% round 16px)` to fill the stage `inset(0% 0% round 12px)`, and the text surfaces at `p ∈ [0.7, 0.95]`.
- **How**: write every style as a pure function of progress `p` (`0–1`) and hand it to `scrub(section, render, { follow: 0.18, still: 0.9 })`. Also provide chapter shortcut buttons so keyboard and click can jump to key progress points.
- **Code**: 

```html
<section class="pin-story" id="pin-story">
  <div class="pin-sticky">
    <div class="pin-bar">
      <strong>01 · Stage pinned segment</strong>
      <button class="pin-jump" type="button">Advance to straightened, expanded state</button>
    </div>
    <div class="pin-frame">
      <div class="pin-media">
        <span class="pin-badge">Real-time rendering pipeline · 60fps</span>
        <p class="pin-caption">Pause to read after straightening: the window fills the stage and the parameters surface in the still segment</p>
      </div>
    </div>
  </div>
</section>
```

```css
.pin-story { position: relative; height: 220vh; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; }
.pin-sticky { position: sticky; top: 0; height: 240px; padding: 14px; display: grid; grid-template-rows: auto 1fr; gap: 10px; overflow: hidden; }
.pin-bar { display: flex; justify-content: space-between; align-items: center; font-size: 13px; }
.pin-jump { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.pin-jump:active { scale: 0.96; }
.pin-frame { perspective: 900px; display: grid; place-items: center; }
.pin-media { width: 100%; height: 100%; border-radius: 12px; background: linear-gradient(135deg, #22302a, #3e5a4b); color: #faf8f1; padding: 16px; box-sizing: border-box; display: flex; flex-direction: column; justify-content: space-between; transform: rotateX(16deg) scale(0.86); clip-path: inset(12% 14% 12% 14% round 16px); transition: transform 280ms var(--ease-out), clip-path 280ms var(--ease-out); }
.pin-badge { align-self: flex-start; padding: 3px 9px; border-radius: 99px; background: rgba(250,248,241,.16); font-size: 11.5px; }
.pin-caption { margin: 0; font-size: 13px; opacity: 0.25; translate: 0 8px; transition: opacity 240ms var(--ease-out), translate 240ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .pin-story { height: auto; } .pin-media { transform: none; clip-path: inset(0% 0% 0% 0% round 12px); transition: none; } .pin-caption { opacity: 1; translate: 0 0; transition: none; } }
```

```js
import { scrub, segment, ease, lerp } from "./motion-kit.js";

document.querySelectorAll('.pin-story').forEach((sec) => {
  const media = sec.querySelector('.pin-media');
  const cap = sec.querySelector('.pin-caption');
  const render = (p) => {
    const t1 = ease(segment(p, 0, 0.5));
    const t2 = ease(segment(p, 0.35, 0.85));
    const t3 = ease(segment(p, 0.7, 0.95));
    const rx = lerp(16, 0, t1).toFixed(2);
    const sc = lerp(0.86, 1, t1).toFixed(3);
    const iy = lerp(12, 0, t2).toFixed(1);
    const ix = lerp(14, 0, t2).toFixed(1);
    media.style.transform = `rotateX(${rx}deg) scale(${sc})`;
    media.style.clipPath = `inset(${iy}% ${ix}% ${iy}% ${ix}% round ${lerp(16, 12, t2).toFixed(0)}px)`;
    cap.style.opacity = String(lerp(0.25, 1, t3));
    cap.style.translate = `0 ${lerp(8, 0, t3).toFixed(1)}px`;
  };
  scrub(sec, render, { follow: 0.18, still: 0.9 });
  let expanded = false;
  sec.querySelector('.pin-jump').addEventListener('click', () => {
    expanded = !expanded;
    render(expanded ? 0.95 : 0);
  });
});
```

- **Common mistakes**: a pinned stage as long as `600vh` with only one small dot moving; text popping out while the image is scaling violently so people read while swaying; the picture staying tilted and never straightening.
- **Reduced motion**: `scrub()` stops automatically at the straightened expanded frame of `still: 0.9`, the outer height returns to `auto`, and the viewport is not locked.
- **Check**: `--scroll-film "#pin-story"` or `--action "click:.pin-jump"`. In the frames the picture frame first turns from tilted to straight, then expands from a small window to fill the stage, and finally the caption surfaces clearly on the still picture; rewinding to 50% retraces the way back.

## Horizontal scroll

- **Purpose**: guidance and origin. Carve a sticky gallery out of a vertical page and map the vertical scroll distance `1:1` to the horizontal advance of a card track, so three or four side-by-side works or process steps slide past sideways like film.
- **When to use / when not to**: for portfolio galleries, four-step hardware teardowns or timeline chapters; ordinary product grids or data tables needing parameter comparison should not be turned into forced horizontal scrolling.
- **Feel and exact values**: outer height `240vh`, inner `sticky`; total track displacement `-(track.scrollWidth - viewport.clientWidth)`, smoothly interpolated by `scrub` (`follow: 0.16`), with the top progress indicator advancing from `0%` to `100%` in sync.
- **How**: compute the `0–1` progress `p` with `scrub()` and set the `.hscroll-track` `translate` to `${-maxShift * p}px 0`; also provide a "next scene" button so keyboard and wheel-less environments can switch.
- **Code**: 

```html
<section class="hscroll-sec" id="hscroll-sec">
  <div class="hscroll-sticky">
    <div class="hscroll-head">
      <strong>02 · Vertical drive of a horizontal gallery</strong>
      <button class="hscroll-step" type="button">Advance gallery →</button>
    </div>
    <div class="hscroll-viewport">
      <div class="hscroll-track">
        <article class="hscroll-card"><b>Scene 1 · Capture</b><span>Record first-screen and interaction frames in a real browser</span></article>
        <article class="hscroll-card"><b>Scene 2 · Slow-mo</b><span>10x slow-motion captures the launch order and overshoot</span></article>
        <article class="hscroll-card"><b>Scene 3 · Check</b><span>Automatically open and close layers to verify the enter and exit loop</span></article>
      </div>
    </div>
  </div>
</section>
```

```css
.hscroll-sec { position: relative; height: 220vh; border: 1px solid #e4e4e7; border-radius: 14px; background: #fff; }
.hscroll-sticky { position: sticky; top: 0; height: 210px; padding: 14px; display: grid; grid-template-rows: auto 1fr; gap: 10px; overflow: hidden; }
.hscroll-head { display: flex; justify-content: space-between; align-items: center; font-size: 13px; }
.hscroll-step { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.hscroll-step:active { scale: 0.96; }
.hscroll-viewport { overflow: hidden; display: flex; align-items: center; }
.hscroll-track { display: flex; gap: 12px; translate: 0 0; transition: translate 260ms var(--ease-out); }
.hscroll-card { flex: 0 0 210px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #faf8f1; display: grid; gap: 6px; font-size: 12.5px; color: #52525b; }
.hscroll-card b { font-size: 13.5px; color: #18181b; }
@media (prefers-reduced-motion: reduce) { .hscroll-sec { height: auto; } .hscroll-track { flex-wrap: wrap; translate: 0 0 !important; transition: none; } }
```

```js
import { scrub, lerp } from "./motion-kit.js";

document.querySelectorAll('.hscroll-sec').forEach((sec) => {
  const vp = sec.querySelector('.hscroll-viewport');
  const track = sec.querySelector('.hscroll-track');
  const render = (p) => {
    const max = Math.max(180, track.scrollWidth - vp.clientWidth);
    track.style.translate = `${-Math.round(lerp(0, max, p))}px 0`;
  };
  scrub(sec, render, { follow: 0.18, still: 0 });
  let step = 0;
  sec.querySelector('.hscroll-step').addEventListener('click', () => {
    step = (step + 1) % 3;
    render(step / 2);
  });
});
```

- **Common mistakes**: intercepting the `wheel` event and calling `preventDefault()` to compute scrolling yourself, so the trackpad stutters or the page gets stuck midway after scrolling out of the gallery; with reduced motion the horizontal track is cut off so the last two cards are invisible.
- **Reduced motion**: the outer height returns to `auto` and `.hscroll-track` becomes `flex-wrap: wrap`, tiling all cards directly.
- **Check**: `--scroll-film "#hscroll-sec"` or `--action "click:.hscroll-step"`. In the 13-frame scroll recording the card track moves smoothly sideways from scene 1 to scene 3, and rewinding to 50% stops exactly on scene 2.

## Image sequence

- **Purpose**: origin and guidance. Map scroll progress to several key state frames or a Canvas vector/bitmap sequence, so users take apart a hardware structure or watch parameters change continuously while scrolling, and any frame they stop on is sharp, not blurred.
- **When to use / when not to**: for hardware cross-sections, structure open-and-close, and optical/acoustic process demos; for a simple whole-image pan or fade use DOM `transform` directly, and do not build a sequence canvas as overkill.
- **Feel and exact values**: `scrub` continuous scrubbing (`follow: 0.2`), frame index `frameIndex = Math.round(p * (totalFrames - 1))`; redraw in place on a single `<canvas>` (or a single sprite sheet with `background-position`), never stacking dozens of `<img>`s crossfading.
- **How**: prepare the state data for every frame in advance (or `await img.decode()` for a decoded bitmap sequence), draw the current frame by `p` in the `scrub` callback and update the left stage label in sync.
- **Code**: 

```html
<section class="seq-sec" id="seq-sec">
  <div class="seq-sticky">
    <div class="seq-meta">
      <span class="seq-phase">Frame 01 / 24 · Closed standby</span>
      <button class="seq-play" type="button">Scrub to cross-section frame</button>
    </div>
    <canvas class="seq-canvas" width="280" height="110" aria-label="Component structure teardown sequence"></canvas>
  </div>
</section>
```

```css
.seq-sec { position: relative; height: 210vh; border: 1px solid #e4e4e7; border-radius: 14px; background: #18221e; color: #faf8f1; }
.seq-sticky { position: sticky; top: 0; height: 190px; padding: 14px; display: grid; grid-template-rows: auto 1fr; gap: 10px; }
.seq-meta { display: flex; justify-content: space-between; align-items: center; font-size: 12.5px; }
.seq-phase { font-variant-numeric: tabular-nums; color: #c9d3c8; }
.seq-play { padding: 5px 11px; border: 0; border-radius: 7px; background: #faf8f1; color: #18221e; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.seq-play:active { scale: 0.96; }
.seq-canvas { width: 100%; height: 110px; border-radius: 10px; background: #111815; display: block; }
@media (prefers-reduced-motion: reduce) { .seq-sec { height: auto; } }
```

```js
import { scrub, lerp } from "./motion-kit.js";

document.querySelectorAll('.seq-sec').forEach((sec) => {
  const canvas = sec.querySelector('.seq-canvas');
  const ctx = canvas.getContext('2d');
  const label = sec.querySelector('.seq-phase');
  const total = 24;
  const draw = (p) => {
    const idx = Math.min(total, Math.max(1, Math.round(p * (total - 1)) + 1));
    const names = ['Closed standby', 'Top cover separates', 'Damping spring deploys', 'Magnetic core fully revealed'];
    const stage = names[Math.min(3, Math.floor(p * 3.99))];
    label.textContent = `Frame ${String(idx).padStart(2, '0')} / ${total} · ${stage}`;
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    const spread = lerp(6, 36, p);
    const cx = canvas.width / 2, cy = canvas.height / 2;
    [-1, 0, 1].forEach((layer, i) => {
      const y = cy + layer * spread;
      const w = 130 - Math.abs(layer) * 18;
      ctx.fillStyle = ['#4e6e5d', '#d4af37', '#7d9483'][i];
      ctx.beginPath();
      ctx.roundRect(cx - w / 2, y - 10, w, 20, 6);
      ctx.fill();
    });
  };
  scrub(sec, draw, { follow: 0.2, still: 0.65 });
  let toggled = false;
  sec.querySelector('.seq-play').addEventListener('click', () => {
    toggled = !toggled;
    draw(toggled ? 0.85 : 0.1);
  });
});
```

- **Common mistakes**: putting 60 `<img style="opacity:0">` in the DOM and changing `opacity` on scroll, which blows up video memory and flickers; switching before the image is decoded so there is a black screen in between.
- **Reduced motion**: `scrub()` renders `still: 0.65` automatically (the frame where the structure is open and the information clearest), without redrawing frequently on scroll.
- **Check**: `--scroll-film "#seq-sec"` or `--action "click:.seq-play"`. In the 13 scroll-recorded frames the three-layer structure pulls apart step by step from tight to cross-section, frame numbers increase continuously, and rewinding to 50% closes it up in sync.

## Text revealed by scroll

- **Purpose**: guidance and brand. In a brand manifesto or core conclusion paragraph, let the sentence light up by semantic chunk with scroll progress from dim (`opacity: 0.22`) to solid (`opacity: 1`), the eye following the highlight to the end of the sentence.
- **When to use / when not to**: at most 1 core manifesto of no more than 3 lines per page; never use scroll lighting for ordinary body text, help docs or terms lists, or users must scroll like mad to read the text.
- **Feel and exact values**: unread words keep `opacity: 0.22` (not `0`, so users know at a glance there is a full passage here), and the current word interpolates from `0.22` to `1` within the local range `[i / N, (i + 1.5) / N]` together with `translate: 0 3px → 0 0`.
- **How**: wrap the manifesto into `<span class="sr-word">` by semantic chunk, keeping the full text readable in the outer element; use `scrub()` and `segment()` to assign progress ranges by word index.
- **Code**: 

```html
<section class="sr-text-sec" id="sr-text-sec">
  <div class="sr-text-sticky">
    <p class="sr-paragraph">
      <span class="sr-word">Good motion</span>
      <span class="sr-word">never steals the show:</span>
      <span class="sr-word">a press gets a response,</span>
      <span class="sr-word">a switch has an origin,</span>
      <span class="sr-word">the eye is quietly led</span>
      <span class="sr-word">to the next step.</span>
    </p>
    <button class="sr-step-btn" type="button">Light up the whole manifesto</button>
  </div>
</section>
```

```css
.sr-text-sec { position: relative; height: 190vh; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; }
.sr-text-sticky { position: sticky; top: 0; height: 170px; padding: 16px; display: flex; flex-direction: column; justify-content: space-between; }
.sr-paragraph { margin: 0; font-size: 17px; font-weight: 600; line-height: 1.6; color: #18181b; display: flex; flex-wrap: wrap; gap: 4px 6px; }
.sr-word { opacity: 0.22; translate: 0 3px; transition: opacity 180ms var(--ease-out), translate 180ms var(--ease-out); }
.sr-step-btn { align-self: flex-start; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sr-step-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .sr-text-sec { height: auto; } .sr-word { opacity: 1 !important; translate: 0 0 !important; transition: none; } }
```

```js
import { scrub, segment, lerp } from "./motion-kit.js";

document.querySelectorAll('.sr-text-sec').forEach((sec) => {
  const words = [...sec.querySelectorAll('.sr-word')];
  const n = words.length;
  const render = (p) => {
    words.forEach((w, i) => {
      const a = (i / n) * 0.78;
      const t = segment(p, a, a + 0.22);
      w.style.opacity = lerp(0.22, 1, t).toFixed(2);
      w.style.translate = `0 ${lerp(3, 0, t).toFixed(1)}px`;
    });
  };
  scrub(sec, render, { follow: 0.2, still: 1 });
  let lit = false;
  sec.querySelector('.sr-step-btn').addEventListener('click', () => {
    lit = !lit;
    render(lit ? 1 : 0.15);
  });
});
```

- **Common mistakes**: setting unlit text to `opacity: 0` so the page looks like it is missing a big blank; splitting a long hundred-character paragraph per character so DOM nodes explode.
- **Reduced motion**: `scrub()` freezes at `still: 1`, and all words show fully at `opacity: 1`.
- **Check**: `--scroll-film "#sr-text-sec"` or `--action "click:.sr-step-btn"`. In the frames the six phrases light up in reading order from light gray to deep black, and fade back as you scroll back.

## Parallax layers

- **Purpose**: brand and origin. The full-width brand wordmark on the first screen shrinks along a path into the top bar as a nav mark with scroll, while the foreground card and background texture pull apart depth with a restrained speed difference, clearing the first-screen stage.
- **When to use / when not to**: for brand sites, studio or feature first screens (combining "wordmark folds into nav" and "first-screen depth"); body paragraphs, buttons and form controls get no parallax displacement, so click positions stay stable.
- **Feel and exact values**: scroll travel `60–120vh`; the wordmark is the same node scaling from `scale(1)` to the top bar mark size `scale(0.38)` (only `transform`, never animating `font-size`), with the foreground layer moving up `-24px`, mid layer `-12px`, background layer `-4px`.
- **How**: the top bar no longer holds a second duplicate mark; use `scrub()` to interpolate the wordmark's `translate/scale` and the layers' `translate` in sync, so the body card rises into the viewport just as the wordmark lands in the top bar slot.
- **Code**: 

```html
<section class="depth-sec" id="depth-sec">
  <div class="depth-sticky">
    <header class="depth-nav">
      <span class="depth-wordmark">ATELIER</span>
      <button class="depth-toggle" type="button">Simulate scroll into top bar</button>
    </header>
    <div class="depth-stage">
      <div class="depth-bg">Far layer · rice-paper texture (-4px)</div>
      <div class="depth-mid">Mid layer · gallery key visual (-12px)</div>
      <div class="depth-fg">Near layer · first-screen guide card (-24px)</div>
    </div>
  </div>
</section>
```

```css
.depth-sec { position: relative; height: 200vh; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; }
.depth-sticky { position: sticky; top: 0; height: 210px; padding: 14px; display: grid; grid-template-rows: auto 1fr; gap: 10px; overflow: hidden; }
.depth-nav { display: flex; justify-content: space-between; align-items: center; height: 32px; border-bottom: 1px solid #e4e4e7; }
.depth-wordmark { display: inline-block; font-size: 28px; font-weight: 800; letter-spacing: 0.08em; color: #18181b; transform-origin: left top; transform: translate(0, 34px) scale(1); transition: transform 260ms var(--ease-out); }
.depth-toggle { padding: 5px 11px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.depth-toggle:active { scale: 0.96; }
.depth-stage { position: relative; padding-top: 32px; display: grid; gap: 6px; }
.depth-bg, .depth-mid, .depth-fg { padding: 8px 12px; border-radius: 8px; font-size: 12px; transition: translate 260ms var(--ease-out); }
.depth-bg { background: #ece8dc; color: #71717a; }
.depth-mid { background: #dce3dd; color: #22302a; margin-left: 12px; }
.depth-fg { background: #fff; color: #18181b; border: 1px solid #d4d4d8; margin-left: 24px; box-shadow: 0 6px 16px rgba(0,0,0,.06); }
@media (prefers-reduced-motion: reduce) { .depth-sec { height: auto; } .depth-wordmark { transform: translate(0, 0) scale(0.48) !important; transition: none; } .depth-bg, .depth-mid, .depth-fg { translate: 0 0 !important; transition: none; } }
```

```js
import { scrub, ease, lerp } from "./motion-kit.js";

document.querySelectorAll('.depth-sec').forEach((sec) => {
  const mark = sec.querySelector('.depth-wordmark');
  const bg = sec.querySelector('.depth-bg');
  const mid = sec.querySelector('.depth-mid');
  const fg = sec.querySelector('.depth-fg');
  const render = (p) => {
    const t = ease(p);
    mark.style.transform = `translate(0, ${lerp(34, 0, t).toFixed(1)}px) scale(${lerp(1, 0.48, t).toFixed(3)})`;
    bg.style.translate = `0 ${lerp(0, -4, t).toFixed(1)}px`;
    mid.style.translate = `0 ${lerp(0, -12, t).toFixed(1)}px`;
    fg.style.translate = `0 ${lerp(0, -24, t).toFixed(1)}px`;
  };
  scrub(sec, render, { follow: 0.18, still: 1 });
  let docked = false;
  sec.querySelector('.depth-toggle').addEventListener('click', () => {
    docked = !docked;
    render(docked ? 1 : 0);
  });
});
```

- **Common mistakes**: transitioning `font-size` directly so the wordmark reflows and jitters every frame during scaling; the first-screen wordmark not yet shrunk up while an identical Logo already sits in the top bar.
- **Reduced motion**: the wordmark is fixed at the top bar mark size, and the three layers drop parallax displacement and align directly.
- **Check**: `--scroll-film "#depth-sec"` or `--action "click:.depth-toggle"`. In the frames the big wordmark folds smoothly into the top-left bar, and the far, mid and near layers rise in the same direction in a `4px`, `12px`, `24px` gradient.

## Grid expand

- **Purpose**: origin. When switching from a 2×2 compact gallery grid to a single main-stage close-up, the selected cell enlarges all the way to fill the stage with `measure()` + `flip()` (or `morphClip`), while the other cells fade out of the way in place; on collapse it shrinks back exactly into the original grid slot.
- **When to use / when not to**: for photography galleries, Bento feature cells clicked to view details and case library expansion; plain text lists or entries that need no large-image detail simply use inline expansion.
- **Feel and exact values**: the selected cell expands into the main stage with `glide` (about `497ms`, no overshoot), and the caption floats up `8px` and fades in `60ms` late with `enter()`; collapsing back to the grid uses `glide` and restores the other cells' opacity in sync.
- **How**: before expanding, call `const first = measure(tile)` on the current cell, switch the container `data-expanded="true"` so the selected cell fills the grid area, then call `flip(tile, first, { feel: "glide" })`.
- **Code**: 

```html
<div class="grid-expand" data-expanded="false">
  <div class="ge-board">
    <button class="ge-tile is-featured" type="button">
      <b>01 · Garden morning mist</b>
      <span class="ge-detail">Expanded state: the main image grows smoothly from its original grid slot to fill the stage, and a second click shrinks it back</span>
    </button>
    <div class="ge-tile"><b>02 · Stone bridge reflection</b></div>
    <div class="ge-tile"><b>03 · Bamboo shadow lattice</b></div>
    <div class="ge-tile"><b>04 · Mossy stone steps</b></div>
  </div>
</div>
```

```css
.grid-expand { width: 280px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.ge-board { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; min-height: 148px; }
.ge-tile { padding: 12px; border: 1px solid #d4d4d8; border-radius: 10px; background: #faf8f1; text-align: left; font: inherit; font-size: 12.5px; color: #18181b; display: flex; flex-direction: column; justify-content: space-between; transition: opacity 160ms var(--ease-out); }
button.ge-tile { cursor: pointer; background: #22302a; color: #faf8f1; border-color: #22302a; }
.ge-detail { font-size: 11.5px; color: #c9d3c8; display: none; margin-top: 8px; }
.grid-expand[data-expanded="true"] .ge-tile:not(.is-featured) { display: none; }
.grid-expand[data-expanded="true"] .ge-tile.is-featured { grid-column: 1 / -1; min-height: 148px; }
.grid-expand[data-expanded="true"] .ge-detail { display: block; }
@media (prefers-reduced-motion: reduce) { .ge-tile { transition: none; } }
```

```js
import { measure, flip, enter } from "./motion-kit.js";

document.querySelectorAll('.grid-expand').forEach((box) => {
  const tile = box.querySelector('.ge-tile.is-featured');
  const detail = box.querySelector('.ge-detail');
  tile.addEventListener('click', () => {
    const first = measure(tile);
    const next = box.dataset.expanded !== 'true';
    box.dataset.expanded = String(next);
    flip(tile, first, { feel: 'glide' });
    if (next) enter(detail, { from: 'up', distance: 6, feel: 'out', delay: 60 });
  });
});
```

- **Common mistakes**: clicking the first cell but having a new frame pop from the screen center with `scale(0)` that bears no positional relation to the original cell; on collapse, `display: none` flashes back to the four-grid.
- **Reduced motion**: `flip()` automatically degrades to a `200ms` in-place fade-in, with no cross-slot scale or displacement.
- **Check**: `--action "click:.ge-tile.is-featured"`. In the frames the dark cell at the top-left spreads smoothly from its own position toward the lower right to fill the whole four-grid area, and a second click shrinks it back to the top-left cell.
