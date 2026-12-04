# Number and chart motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Number roll](#number-roll)
- [Chart first draw](#chart-first-draw)
- [Data update interpolation](#data-update-interpolation)
- [Progress ring](#progress-ring)
- [A live data row added](#a-live-data-row-added)

## Number roll

- **Purpose**: feedback and origin. Shows whether amounts, votes or quotas went up or down.
- **Feel**: single-slot roll with `snap` (or `glide`); large jumps with `countTo`, `480ms` total.
- **How**: `font-variant-numeric: tabular-nums` is required to lock fixed-width digits so numbers do not jitter sideways when changing. Small plus-one/minus-one changes use an up/down wheel slot (on increase the old value moves up `-100%` and the new one rises from `100%` below; the reverse on decrease). For large changes in the thousands, interpolate only the last two or three digits or the whole value with a `480ms` deceleration; never crawl from `0` for `2000ms`.
- **Code**:

```html
<div class="ticker-box">
  <span class="ticker-label">Current seats</span> <span class="ticker-viewport" data-step="0"> <span class="ticker-strip"><b>128</b><b>129</b></span> </span> <button class="ticker-add" type="button">+1 seat</button>
</div>
```

```css
.ticker-box { display: inline-flex; align-items: center; gap: 12px; padding: 10px 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; font-variant-numeric: tabular-nums; }
.ticker-viewport { display: inline-block; height: 24px; overflow: hidden; line-height: 24px; font-weight: 700; font-size: 18px; }
.ticker-strip { display: grid; translate: 0 0; transition: translate var(--spring-snap-duration) var(--spring-snap); }
.ticker-viewport[data-step="1"] .ticker-strip { translate: 0 -24px; }
.ticker-add { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ticker-add:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ticker-strip { transition: none; } }
```

```js
document.querySelectorAll('.ticker-box').forEach((box) => {
  const vp = box.querySelector('.ticker-viewport');
  box.querySelector('.ticker-add').addEventListener('click', () => {
    vp.dataset.step = vp.dataset.step === '1' ? '0' : '1';
  });
});
```

- **Common mistakes**: no `tabular-nums`, so the whole line jitters sideways as the number rolls; 12 metric cards in a back office all rolling from `0` for 2 seconds on page entry.
- **Reduced motion**: update to the new number directly, no wheel movement.
- **Check**: `--action "click:.ticker-add"`. In the frames `128` slides out upward while `129` pushes up from the bottom in sync, and the frame width does not move.

## Chart first draw

- **Purpose**: guidance. Reveals the main trend line or bars in time-axis order, leading the eye to read the trend.
- **Feel**: line stroke with `500ms --ease-out`; bar growth with `glide`.
- **How**: line charts draw left to right in one stroke with `pathLength="100"`, `stroke-dasharray: 100` and `stroke-dashoffset: 100 → 0`; bar charts set `transform-origin: bottom` and grow from `scaleY(0.15)` with `opacity: 0` to `1` (never squeezed from an all-zero `scale(0)`), total within `500ms`. A chart already drawn once uses "data update interpolation" when filters switch, never clearing to zero and redrawing.
- **Code**:

```html
<div class="chart-first" data-drawn="true">
  <svg class="chart-svg" viewBox="0 0 220 70" aria-label="Weekly active trend"> <path class="chart-line" pathLength="100" d="M10 56 L62 42 L114 48 L166 22 L210 12"/> </svg> <button class="chart-replay" type="button">Redraw trend line</button>
</div>
```

```css
.chart-first { display: grid; gap: 8px; width: 260px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.chart-svg { width: 100%; height: 70px; overflow: visible; }
.chart-line { fill: none; stroke: #18181b; stroke-width: 2.5; stroke-linecap: round; stroke-linejoin: round; stroke-dasharray: 100; stroke-dashoffset: 100; opacity: 0; transition: stroke-dashoffset 480ms var(--ease-out), opacity 150ms var(--ease-out); }
.chart-first[data-drawn="true"] .chart-line { stroke-dashoffset: 0; opacity: 1; }
.chart-replay { justify-self: start; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.chart-replay:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .chart-line { transition: none; } }
```

```js
document.querySelectorAll('.chart-first').forEach((box) => {
  box.querySelector('.chart-replay').addEventListener('click', () => {
    box.dataset.drawn = 'false';
    requestAnimationFrame(() => requestAnimationFrame(() => { box.dataset.drawn = 'true'; }));
  });
});
```

- **Common mistakes**: 20 bars queued at `100ms` each take over 2 seconds to draw; `<g>` nodes already positioned with SVG `transform="translate(...)"` also get a CSS `transform`, resetting their coordinates and misplacing them.
- **Reduced motion**: render the chart statically in its final state.
- **Check**: `--action "click:.chart-replay"`. In the frames the line extends smoothly from its left start to the top-right end, with no flicker or gaps.

## Data update interpolation

- **Purpose**: origin. When switching periods (day/week/month), each bar or node transitions directly from its current value to the new one, so rises and falls are visible at a glance.
- **Feel**: `glide` (or `280ms --ease-out`).
- **How**: do not destroy and rebuild the chart DOM. Keep the same bars and change only each bar's `scaleY(var(--v))` (`transform-origin: bottom`), so tall ones come down and short ones go up. Axis ticks and top values switch in sync with `tabular-nums`.
- **Code**:

```html
<div class="bars-interp" data-period="week">
  <div class="bars-plot"> <span class="bar-col" style="--v:0.55"></span> <span class="bar-col" style="--v:0.85"></span> <span class="bar-col" style="--v:0.65"></span> </div> <button class="bars-switch" type="button">Switch week / month data</button>
</div>
```

```css
.bars-interp { display: grid; gap: 10px; width: 260px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.bars-plot { display: flex; align-items: stretch; gap: 14px; height: 72px; padding: 6px 10px 0; border-bottom: 1px solid #e4e4e7; }
.bar-col { flex: 1; border-radius: 6px 6px 0 0; background: #18181b; transform-origin: bottom center; scale: 1 var(--v, 0.5); transition: scale var(--spring-glide-duration) var(--spring-glide), background-color 180ms var(--ease-out); }
.bars-interp[data-period="month"] .bar-col:nth-child(1) { --v: 0.9; background: #3f3f46; }
.bars-interp[data-period="month"] .bar-col:nth-child(2) { --v: 0.5; background: #3f3f46; }
.bars-interp[data-period="month"] .bar-col:nth-child(3) { --v: 0.95; background: #3f3f46; }
.bars-switch { justify-self: start; padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.bars-switch:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .bar-col { transition: none; } }
```

```js
document.querySelectorAll('.bars-interp').forEach((box) => {
  box.querySelector('.bars-switch').addEventListener('click', () => {
    box.dataset.period = box.dataset.period === 'month' ? 'week' : 'month';
  });
});
```

- **Common mistakes**: every filter switch resets the bars to zero and regrows them, so you cannot see which column rose or fell; re-laying out the `height` property every frame.
- **Reduced motion**: each column jumps to its new height.
- **Check**: `--action "click:.bars-switch" --action "spam:.bars-switch"`. In the frames the three bars keep aligned bottoms and stretch directly from old to new heights, turning back smoothly midway on rapid clicks.

## Progress ring

- **Purpose**: feedback and guidance. Shows quota usage or task completion at a glance and gives one clean confirmation when full.
- **Feel**: arc advance with `glide`; the center check or number on reaching full with `snap`.
- **How**: SVG `<circle pathLength="100">` with `stroke-dasharray: 100` and `stroke-dashoffset: calc(100 - var(--pct, 65))`, the whole rotated `-90deg` counterclockwise to start drawing at 12 o'clock. Transition the arc length only when the real percentage changes; never turn a progress ring with a definite percentage into an endlessly spinning loader.
- **Code**:

```html
<div class="ring-card" data-full="false">
  <svg class="ring-svg" viewBox="0 0 44 44" aria-label="Storage quota"> <circle class="ring-track" cx="22" cy="22" r="17"/> <circle class="ring-meter" cx="22" cy="22" r="17" pathLength="100"/> </svg> <strong class="ring-num">65%</strong> <button class="ring-boost" type="button">Advance to 100%</button>
</div>
```

```css
.ring-card { display: inline-flex; align-items: center; gap: 12px; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; font-variant-numeric: tabular-nums; }
.ring-svg { width: 42px; height: 42px; rotate: -90deg; }
.ring-track { fill: none; stroke: #e4e4e7; stroke-width: 4; }
.ring-meter { fill: none; stroke: #18181b; stroke-width: 4; stroke-linecap: round; stroke-dasharray: 100; stroke-dashoffset: 35; transition: stroke-dashoffset var(--spring-glide-duration) var(--spring-glide), stroke 180ms var(--ease-out); }
.ring-num { transition: scale var(--spring-snap-duration) var(--spring-snap), color 180ms var(--ease-out); }
.ring-card[data-full="true"] .ring-meter { stroke-dashoffset: 0; stroke: #15803d; }
.ring-card[data-full="true"] .ring-num { color: #15803d; scale: 1.06; }
.ring-boost { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ring-boost:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ring-meter, .ring-num { scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.ring-card').forEach((card) => {
  const num = card.querySelector('.ring-num');
    card.querySelector('.ring-boost').addEventListener('click', () => { const full = card.dataset.full !== 'true'; card.dataset.full = full; num.textContent = full ? '100%' : '65%';
  });
});
```

- **Common mistakes**: every component re-render runs a full round from `0%` to `65%` again; no `stroke-linecap: round`, or a small dot tail left at `0%`.
- **Reduced motion**: arc and percentage jump to the new state.
- **Check**: `--action "click:.ring-boost"`. In the frames the arc closes clockwise all the way and turns green, the number switching to `100%` in sync.

## A live data row added

- **Purpose**: origin and guidance. Marks which row just arrived in a monitoring stream or order table, without scrambling the list the user is reading.
- **Feel**: old rows moving down and the new row surfacing with `glide`; the highlight background fading with `500ms --ease-out`.
- **How**: when the user is at the top (`scrollTop === 0`), existing rows move down one slot with FLIP and the new row slides in from `opacity: 0; translate: 0 -8px` with a light highlight background, then fades back to white. If the user is scrolled down reading older records, new data only shows a "N new records" pill at the top; never push away rows in the current viewport.
- **Code**:

```html
<div class="stream-box">
  <button class="stream-push" type="button">Push new event</button> <ul class="stream-list"> <li class="stream-row"><span>14:02 Node tokyo-02 responding normally</span></li> <li class="stream-row"><span>14:01 Certificate auto-renewal done</span></li> </ul>
</div>
```

```css
.stream-box { width: 280px; }
.stream-push { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.stream-push:active { scale: 0.96; }
.stream-list { list-style: none; margin: 10px 0 0; padding: 0; display: grid; gap: 6px; font-variant-numeric: tabular-nums; }
.stream-row { padding: 9px 12px; border: 1px solid #e4e4e7; border-radius: 8px; background: #fff; font-size: 13px; transition: background-color 480ms var(--ease-out); }
.stream-row[data-fresh="true"] { background: #fef9c3; }
```

```js
import { enter, measure, flip } from "./motion-kit.js";

document.querySelectorAll('.stream-box').forEach((box) => {
  const list = box.querySelector('.stream-list');
  let seq = 3;
  box.querySelector('.stream-push').addEventListener('click', () => {
    const oldRows = [...list.children];
    const firsts = new Map(oldRows.map((el) => [el, measure(el)]));
    const li = document.createElement('li');
    li.className = 'stream-row';
    li.dataset.fresh = 'true';
    li.innerHTML = `<span>14:0${seq++} New live webhook push</span>`;
    list.prepend(li);
    if (list.children.length > 4) list.lastElementChild.remove();
    enter(li, { from: 'down', distance: 8, feel: 'glide' });
    oldRows.forEach((el) => el.isConnected && flip(el, firsts.get(el), { feel: 'glide' }));
    requestAnimationFrame(() => { delete li.dataset.fresh; });
  });
});
```

- **Common mistakes**: the whole table flickers and repaints every second a row arrives; the user is selecting a log line below to copy, and a new row inserted at the top shifts the selection.
- **Reduced motion**: the new row appears directly at the top with a light highlight hint; old rows go straight into place without sliding.
- **Check**: `--action "click:.stream-push"`. In the frames old records move down steadily to free the first row, and the new record slides in with a light yellow background that fades to white.
