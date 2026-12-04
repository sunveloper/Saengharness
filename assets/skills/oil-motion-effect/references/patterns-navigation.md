# Navigation and workspace control motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Bottom tab bar switch](#bottom-tab-bar-switch)
- [Sidebar collapse and expand](#sidebar-collapse-and-expand)
- [⌘K command palette](#k-command-palette)
- [Dropdown select](#dropdown-select)
- [Tooltip](#tooltip)
- [Stepper advance](#stepper-advance)
- [Pagination switch](#pagination-switch)
- [Status pill expand](#status-pill-expand)
- [Magnetic icon dock](#magnetic-icon-dock)

## Bottom tab bar switch

- **Purpose**: origin and feedback. The bottom indicator block slides to the new tab to mark the horizontal position, and the newly selected icon bounces lightly to confirm it landed.
- **Feel**: indicator moves sideways with `snap`; the selected icon bounces lightly with `pop` (amplitude within `1.12` times).
- **How**: the indicator `.tabbar-pill` is its own layer and slides over on switch with `translate: calc(var(--idx) * 100%) 0`; the clicked icon pops from `scale: 0.92` to `1.08` and settles back to `1`, while the old tab's icon only lowers opacity without bouncing back.
- **Code**: 

```html
<nav class="tabbar" style="--idx:0" aria-label="Main navigation">
  <span class="tabbar-pill" aria-hidden="true"></span>
  <button class="tabbar-item" type="button" aria-selected="true"><i class="tb-ico">⌂</i><span>Home</span></button>
  <button class="tabbar-item" type="button" aria-selected="false"><i class="tb-ico">◈</i><span>Explore</span></button>
  <button class="tabbar-item" type="button" aria-selected="false"><i class="tb-ico">◉</i><span>Me</span></button>
</nav>
```

```css
.tabbar { position: relative; display: grid; grid-template-columns: repeat(3, 1fr); width: 280px; padding: 4px; border: 1px solid #e4e4e7; border-radius: 14px; background: #fff; }
.tabbar-pill { position: absolute; top: 4px; bottom: 4px; left: 4px; width: calc((100% - 8px) / 3); border-radius: 10px; background: #f4f4f5; translate: calc(var(--idx, 0) * 100%) 0; transition: translate var(--spring-snap-duration) var(--spring-snap); }
.tabbar-item { position: relative; z-index: 1; display: grid; justify-items: center; gap: 2px; padding: 6px 0; border: 0; background: none; font: inherit; font-size: 11px; color: #71717a; cursor: pointer; transition: color 150ms var(--ease-out), scale 100ms var(--ease-out); }
.tabbar-item:active { scale: 0.95; }
.tabbar-item[aria-selected="true"] { color: #18181b; font-weight: 600; }
.tb-ico { font-style: normal; font-size: 15px; display: inline-block; transition: scale var(--spring-pop-duration) var(--spring-pop), translate var(--spring-pop-duration) var(--spring-pop); }
.tabbar-item[aria-selected="true"] .tb-ico { scale: 1.08; translate: 0 -1px; }
@media (prefers-reduced-motion: reduce) { .tabbar-pill, .tb-ico { translate: 0 0; scale: 1; transition: none; } .tabbar-pill { translate: calc(var(--idx, 0) * 100%) 0; } }
```

```js
document.querySelectorAll('.tabbar').forEach((bar) => {
  const items = [...bar.querySelectorAll('.tabbar-item')];
  items.forEach((btn, idx) => {
    btn.addEventListener('click', () => {
      bar.style.setProperty('--idx', idx);
      items.forEach((el, i) => el.setAttribute('aria-selected', i === idx));
    });
  });
});
```

- **Common mistakes**: the indicator transitions with `left` and drops frames; every tab's icon bounces around on each switch; scaling past `1.3` times pushes the text out of the bar.
- **Reduced motion**: the indicator jumps straight to the target slot, and icons do no scale or lift.
- **Check**: `--action "click:.tabbar-item:nth-child(3)" --action "spam:.tabbar-item:nth-child(4)"`. In the frames the bottom block slides continuously to the new tab, and the selected icon bounces slightly once and stops.

## Sidebar collapse and expand

- **Purpose**: origin. When the sidebar collapses to a narrow rail, the main content area takes over the space smoothly in sync, menu text fades out before narrowing, and never crumples into vertical garbage.
- **Feel**: expand with `glide`; collapse with `--ease-out` `220ms`; the fold arrow with `snap`.
- **How**: the outer container switches `grid-template-columns: 156px 1fr` and `48px 1fr` (or a mobile drawer uses `translate`), and menu text gets `white-space: nowrap`. On collapse the text fades out within `100ms` first, on expand it fades in `50ms` late, and icons stay pinned on the same left axis without wobble.
- **Code**: 

```html
<div class="side-shell" data-collapsed="false">
  <aside class="side-nav">
    <button class="side-toggle" type="button" aria-label="Collapse or expand sidebar"><span class="side-arr">⇤</span></button>
    <div class="side-item"><i>▤</i><span class="side-txt">Project board</span></div>
    <div class="side-item"><i>◷</i><span class="side-txt">Release log</span></div>
  </aside>
  <section class="side-main">Main workspace canvas</section>
</div>
```

```css
.side-shell { display: grid; grid-template-columns: 156px 1fr; width: 300px; height: 116px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; transition: grid-template-columns var(--spring-glide-duration) var(--spring-glide); }
.side-shell[data-collapsed="true"] { grid-template-columns: 48px 1fr; transition: grid-template-columns 220ms var(--ease-out); }
.side-nav { padding: 8px; border-right: 1px solid #e4e4e7; background: #fafafa; display: grid; align-content: start; gap: 4px; overflow: hidden; }
.side-toggle { width: 32px; height: 28px; border: 1px solid #e4e4e7; border-radius: 7px; background: #fff; cursor: pointer; display: grid; place-items: center; transition: scale 100ms var(--ease-out); }
.side-toggle:active { scale: 0.94; }
.side-arr { display: inline-block; font-size: 12px; transition: rotate var(--spring-snap-duration) var(--spring-snap); }
.side-shell[data-collapsed="true"] .side-arr { rotate: 180deg; }
.side-item { display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 7px; border-radius: 7px; font-size: 12px; white-space: nowrap; }
.side-item i { font-style: normal; flex: none; width: 16px; text-align: center; }
.side-txt { opacity: 1; translate: 0 0; transition: opacity 180ms 50ms var(--ease-out), translate 180ms 50ms var(--ease-out); }
.side-shell[data-collapsed="true"] .side-txt { opacity: 0; translate: -4px 0; pointer-events: none; transition: opacity 100ms var(--ease-exit), translate 100ms var(--ease-exit); }
.side-main { display: grid; place-items: center; font-size: 12px; color: #71717a; }
@media (prefers-reduced-motion: reduce) { .side-shell, .side-shell[data-collapsed="true"], .side-arr, .side-txt { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.side-shell').forEach((shell) => {
  shell.querySelector('.side-toggle').addEventListener('click', () => {
    shell.dataset.collapsed = shell.dataset.collapsed !== 'true';
  });
});
```

- **Common mistakes**: not locking `white-space: nowrap`, so during narrowing the text wraps character by character and the sidebar height jumps around; icons centered when expanded but left-aligned when collapsed, flashing sideways on switch.
- **Reduced motion**: sidebar column width and text visibility go straight to their final state.
- **Check**: `--action "click:.side-toggle"`. In the frames the icon column stays on the left axis, text hides first then the bar narrows, and on expand the text fades in smoothly as the bar width arrives.

## ⌘K command palette

- **Purpose**: guidance and feedback. On a shortcut key or the search bar, the panel pops quickly from an anchor in the upper middle of the viewport and focuses the input; the selection highlight bar follows the up and down keys snugly.
- **Feel**: open with `glide` (or `--ease-out` `200ms`), close with `--ease-exit` `130ms`; the highlight bar changes position with `snap`.
- **How**: place the panel high (about `18%` from the top edge); on open go from `scale: 0.96; translate: 0 -6px; opacity: 0` to `1`, never scaling up from `scale(0)`; make the list selection background its own `.cmd-active-bg` block that slides with the selected index `translate: 0 calc(var(--row) * 32px)`.
- **Code**: 

```html
<div class="cmd-demo" data-open="false" style="--row:0">
  <button class="cmd-trigger" type="button">⌘K opens the command palette</button>
  <div class="cmd-dialog" role="dialog" aria-label="Command palette">
    <div class="cmd-input">Search commands or jump to a page…</div>
    <div class="cmd-list">
      <span class="cmd-active-bg" aria-hidden="true"></span>
      <button class="cmd-row" type="button" data-idx="0">Export spring feel variables</button>
      <button class="cmd-row" type="button" data-idx="1">Run frame-by-frame motion check</button>
    </div>
  </div>
</div>
```

```css
.cmd-demo { position: relative; width: 300px; }
.cmd-trigger { padding: 7px 12px; border: 1px solid #d4d4d8; border-radius: 8px; background: #fff; font: inherit; font-size: 13px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.cmd-trigger:active { scale: 0.97; }
.cmd-dialog { margin-top: 8px; padding: 8px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; box-shadow: 0 14px 30px rgba(0,0,0,.1); transform-origin: top center; opacity: 0; scale: 0.96; translate: 0 -6px; visibility: hidden; pointer-events: none; transition: opacity 130ms var(--ease-exit), scale 130ms var(--ease-exit), translate 130ms var(--ease-exit), visibility 0s 130ms; }
.cmd-demo[data-open="true"] .cmd-dialog { opacity: 1; scale: 1; translate: 0 0; visibility: visible; pointer-events: auto; transition: opacity 180ms var(--ease-out), scale var(--spring-glide-duration) var(--spring-glide), translate var(--spring-glide-duration) var(--spring-glide), visibility 0s; }
.cmd-input { padding: 6px 8px 8px; border-bottom: 1px solid #f4f4f5; font-size: 12px; color: #71717a; }
.cmd-list { position: relative; margin-top: 6px; display: grid; }
.cmd-active-bg { position: absolute; top: 0; left: 0; right: 0; height: 32px; border-radius: 7px; background: #f4f4f5; translate: 0 calc(var(--row, 0) * 32px); transition: translate var(--spring-snap-duration) var(--spring-snap); }
.cmd-row { position: relative; z-index: 1; height: 32px; padding: 0 10px; border: 0; background: none; font: inherit; font-size: 12px; text-align: left; cursor: pointer; transition: scale 100ms var(--ease-out); }
.cmd-row:active { scale: 0.985; }
@media (prefers-reduced-motion: reduce) { .cmd-dialog, .cmd-active-bg { scale: 1; translate: 0 0; transition: none; } .cmd-active-bg { translate: 0 calc(var(--row, 0) * 32px); } }
```

```js
document.querySelectorAll('.cmd-demo').forEach((demo) => {
  demo.querySelector('.cmd-trigger').addEventListener('click', () => {
    demo.dataset.open = demo.dataset.open !== 'true';
  });
  demo.querySelectorAll('.cmd-row').forEach((row) => {
    row.addEventListener('click', () => {
      demo.style.setProperty('--row', row.dataset.idx);
    });
  });
});
```

- **Common mistakes**: a command palette, a high-frequency productivity tool, with a sluggish 500ms scale plus row-by-row fly-in, so the panel has not finished appearing when the user presses a key.
- **Reduced motion**: the panel only fades in and out, and the highlight bar jumps straight to the selected row.
- **Check**: `--action "click:.cmd-trigger" --action "click:.cmd-row:last-child"`. In the frames the command palette drops into place quickly from the upper edge, and clicking the second row slides the gray block down cleanly.

## Dropdown select

- **Purpose**: origin and feedback. The layer expands from the trigger's bottom edge with the arrow flipping in sync; after a selection the layer collapses quickly and updates the current value.
- **Feel**: open with `--ease-out` `180ms`; close with `--ease-exit` `120ms`; arrow rotation with `snap`.
- **How**: the dropdown list uses `transform-origin: top center` and expands from `scale: 0.96; translate: 0 -4px; opacity: 0`; menu items appear all at once, the check mark on the selected item shows with `snap`, and after selecting the layer collapses within `120ms`.
- **Code**: 

```html
<div class="sel-box" data-open="false">
  <button class="sel-btn" type="button" aria-expanded="false">
    <span class="sel-val">Feel: snap (229ms)</span>
    <span class="sel-arr" aria-hidden="true">▾</span>
  </button>
  <div class="sel-pop" role="listbox">
    <button class="sel-opt" type="button" aria-selected="true">✓ Feel: snap (229ms)</button>
    <button class="sel-opt" type="button" aria-selected="false">Feel: glide (497ms)</button>
  </div>
</div>
```

```css
.sel-box { position: relative; width: 260px; }
.sel-btn { display: flex; align-items: center; justify-content: space-between; width: 100%; padding: 8px 12px; border: 1px solid #d4d4d8; border-radius: 9px; background: #fff; font: inherit; font-size: 13px; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 150ms var(--ease-out); }
.sel-btn:active { scale: 0.98; }
.sel-arr { transition: rotate var(--spring-snap-duration) var(--spring-snap); }
.sel-box[data-open="true"] .sel-arr { rotate: 180deg; }
.sel-pop { margin-top: 6px; padding: 4px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; box-shadow: 0 10px 24px rgba(0,0,0,.08); transform-origin: top center; opacity: 0; scale: 0.96; translate: 0 -4px; visibility: hidden; pointer-events: none; transition: opacity 120ms var(--ease-exit), scale 120ms var(--ease-exit), translate 120ms var(--ease-exit), visibility 0s 120ms; }
.sel-box[data-open="true"] .sel-pop { opacity: 1; scale: 1; translate: 0 0; visibility: visible; pointer-events: auto; transition: opacity 180ms var(--ease-out), scale 180ms var(--ease-out), translate 180ms var(--ease-out), visibility 0s; }
.sel-opt { display: block; width: 100%; padding: 7px 10px; border: 0; border-radius: 7px; background: none; font: inherit; font-size: 12px; text-align: left; cursor: pointer; transition: background-color 120ms var(--ease-out), scale 100ms var(--ease-out); }
.sel-opt:hover { background: #f4f4f5; }
.sel-opt:active { scale: 0.985; }
@media (prefers-reduced-motion: reduce) { .sel-arr, .sel-pop { scale: 1; translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.sel-box').forEach((box) => {
  const btn = box.querySelector('.sel-btn');
  const val = box.querySelector('.sel-val');
  btn.addEventListener('click', () => {
    const open = box.dataset.open !== 'true';
    box.dataset.open = open;
    btn.setAttribute('aria-expanded', open);
  });
  box.querySelectorAll('.sel-opt').forEach((opt) => {
    opt.addEventListener('click', () => {
      val.textContent = opt.textContent.replace(/^✓\s*/, '');
      box.dataset.open = 'false';
      btn.setAttribute('aria-expanded', 'false');
    });
  });
});
```

- **Common mistakes**: a slow expanding accordion that shoves every form item below it down; closing as slowly as opening.
- **Reduced motion**: the dropdown layer shows and hides directly, and the arrow does not rotate.
- **Check**: `--action "click:.sel-btn" --action "click:.sel-opt:last-child"`. In the frames the dropdown pops right against the button's bottom edge and collapses quickly after a selection.

## Tooltip

- **Purpose**: guidance. On first hover it appears after a delay, so the mouse sweeping across a row of icons does not flash a string of bubbles along the way; once already in the tooltip state, moving to an adjacent button switches immediately and slides position without waiting for the delay again.
- **Feel**: first appearance `--ease-out` `150ms`; moving sideways between adjacent buttons `snap`; on leaving collapse at once with `--ease-exit` `110ms`, and coming back within `350ms` does not wait for the delay.
- **How**: the same toolbar shares one `.tip-floating` and one cooldown state `warm`. The first entry waits `260ms` (a click on the demo button triggers it immediately and switches to the adjacent item) before opening; while `warm`, switching to the neighbouring button has a `0ms` delay and the bubble slides over the new button with `translate: var(--tx) 0`.
- **Code**: 

```html
<div class="tip-bar" data-show="false" style="--tx:0px">
  <div class="tip-floating" role="tooltip">Snap to grid (G)</div>
  <button class="tip-tool" type="button" data-tip="Snap to grid (G)" data-x="0">⊞ Grid</button>
  <button class="tip-tool" type="button" data-tip="Ruler guides (R)" data-x="88">⊢ Ruler</button>
  <button class="tip-tool" type="button" data-tip="Pixel preview (P)" data-x="176">▣ Pixels</button>
</div>
```

```css
.tip-bar { position: relative; display: inline-flex; gap: 8px; padding-top: 36px; }
.tip-floating { position: absolute; top: 0; left: 0; padding: 4px 9px; border-radius: 6px; background: #18181b; color: #fff; font-size: 11px; white-space: nowrap; pointer-events: none; transform-origin: bottom center; opacity: 0; scale: 0.96; translate: var(--tx, 0px) 4px; transition: opacity 110ms var(--ease-exit), scale 110ms var(--ease-exit), translate var(--spring-snap-duration) var(--spring-snap); }
.tip-bar[data-show="true"] .tip-floating { opacity: 1; scale: 1; translate: var(--tx, 0px) 0; transition: opacity 150ms var(--ease-out), scale 150ms var(--ease-out), translate var(--spring-snap-duration) var(--spring-snap); }
.tip-tool { width: 80px; padding: 7px 0; border: 1px solid #d4d4d8; border-radius: 8px; background: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 140ms var(--ease-out); }
.tip-tool:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .tip-floating, .tip-bar[data-show="true"] .tip-floating { scale: 1; transition: opacity 100ms var(--ease-out); } }
```

```js
document.querySelectorAll('.tip-bar').forEach((bar) => {
  const tip = bar.querySelector('.tip-floating');
  let warm = false, timer = null, coolTimer = null;
  const showFor = (btn, immediate = false) => {
    clearTimeout(timer); clearTimeout(coolTimer);
    const delay = (warm || immediate) ? 0 : 260;
    timer = setTimeout(() => {
      warm = true;
      tip.textContent = btn.dataset.tip;
      bar.style.setProperty('--tx', `${btn.dataset.x}px`);
      bar.dataset.show = 'true';
    }, delay);
  };
  bar.querySelectorAll('.tip-tool').forEach((btn) => {
    btn.addEventListener('mouseenter', () => showFor(btn, false));
    btn.addEventListener('click', () => showFor(btn, true));
  });
  bar.addEventListener('mouseleave', () => {
    clearTimeout(timer);
    bar.dataset.show = 'false';
    coolTimer = setTimeout(() => { warm = false; }, 350);
  });
});
```

- **Common mistakes**: popping on contact with a 0ms delay so sweeping the mouse across the toolbar sounds like firecrackers; or having already seen one tooltip and still waiting half a second dumbly after moving to the next button.
- **Reduced motion**: the bubble fades in and out directly above the target button, with no sideways slide.
- **Check**: `--action "click:.tip-tool:first-of-type" --action "click:.tip-tool:nth-of-type(2)"`. In the frames the first bubble floats up above the first button, and when the neighbouring button is clicked right after, the bubble slides over sideways without closi

## Stepper advance

- **Purpose**: origin and feedback. The connector line fills from the current step to the next along the flow, finished nodes get a check mark, and the next step's ring lights up with a light bounce.
- **Feel**: connector advance with `glide` (`transform-origin: left center` scaling); node lighting and check mark with `snap`.
- **How**: put a `.step-fill` layer in the track between two steps and advance it with `scale: 0 1 → 1 1` (not a `width` transition); as the line arrives, the target step's dot rises from `scale: 0.94` to `1` and switches to a dark border.
- **Code**: 

```html
<div class="stepper" data-step="1">
  <div class="step-track">
    <span class="step-node is-done">✓</span>
    <span class="step-rail"><i class="step-fill f1"></i></span>
    <span class="step-node n2">2</span>
    <span class="step-rail"><i class="step-fill f2"></i></span>
    <span class="step-node n3">3</span>
  </div>
  <button class="step-next" type="button">Advance to next step</button>
</div>
```

```css
.stepper { width: 280px; }
.step-track { display: flex; align-items: center; gap: 6px; margin-bottom: 12px; }
.step-node { width: 26px; height: 26px; border: 1.5px solid #d4d4d8; border-radius: 50%; background: #fff; color: #71717a; font-size: 12px; font-weight: 600; display: grid; place-items: center; transition: scale var(--spring-snap-duration) var(--spring-snap), background-color 180ms var(--ease-out), border-color 180ms var(--ease-out), color 180ms var(--ease-out); }
.step-node.is-done, .stepper[data-step="2"] .n2, .stepper[data-step="3"] .n2, .stepper[data-step="3"] .n3 { background: #18181b; border-color: #18181b; color: #fff; }
.step-rail { flex: 1; height: 3px; border-radius: 99px; background: #e4e4e7; overflow: hidden; }
.step-fill { display: block; width: 100%; height: 100%; background: #18181b; transform-origin: left center; scale: 0 1; transition: scale var(--spring-glide-duration) var(--spring-glide); }
.stepper[data-step="2"] .f1, .stepper[data-step="3"] .f1, .stepper[data-step="3"] .f2 { scale: 1 1; }
.step-next { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.step-next:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .step-node, .step-fill { transition: none; } }
```

```js
document.querySelectorAll('.stepper').forEach((box) => {
  box.querySelector('.step-next').addEventListener('click', () => {
    const cur = Number(box.dataset.step) || 1;
    box.dataset.step = cur >= 3 ? 1 : cur + 1;
  });
});
```

- **Common mistakes**: before the connector has flowed across, the circle of step 3 suddenly turns black at millisecond 0; transitioning the progress bar with `width`, causing reflow.
- **Reduced motion**: the progress bar and node colors switch directly.
- **Check**: `--action "click:.step-next"`. In the frames the black progress bar flows smoothly left to right to fill the track, and the target node lights up right behind it.

## Pagination switch

- **Purpose**: origin. When paging forward new content slides in from the right and old content leaves to the left; paging back reverses the direction, so the user knows which segment of the list they are on.
- **Feel**: the page indicator and content sideways movement both use `snap` (small cards) or `glide` (whole lists).
- **How**: record the previous page `prev` and the new page `next`, decide from `dir = next > prev ? 1 : -1` that new content slides from `translate: calc(dir * 14px) 0; opacity: 0` into `0 0`, while the selection slider of the bottom pager slides to the matching page.
- **Code**: 

```html
<div class="pager-box" style="--p:0">
  <div class="pager-stage">
    <div class="pager-pane">Page 1 · Spring presets and physics parameter table</div>
  </div>
  <div class="pager-bar">
    <span class="pager-pill" aria-hidden="true"></span>
    <button class="pager-btn" type="button" data-page="0" aria-current="page">1</button>
    <button class="pager-btn" type="button" data-page="1">2</button>
    <button class="pager-btn" type="button" data-page="2">3</button>
  </div>
</div>
```

```css
.pager-box { width: 280px; }
.pager-stage { overflow: hidden; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fafafa; }
.pager-pane { padding: 14px; font-size: 13px; color: #18181b; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 180ms var(--ease-out); }
.pager-bar { position: relative; display: inline-grid; grid-template-columns: repeat(3, 32px); padding: 3px; border-radius: 9px; background: #e4e4e7; }
.pager-pill { position: absolute; top: 3px; bottom: 3px; left: 3px; width: 32px; border-radius: 6px; background: #fff; translate: calc(var(--p, 0) * 32px) 0; transition: translate var(--spring-snap-duration) var(--spring-snap); }
.pager-btn { position: relative; z-index: 1; height: 26px; border: 0; background: none; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.pager-btn:active { scale: 0.94; }
@media (prefers-reduced-motion: reduce) { .pager-pane, .pager-pill { transition: none; } }
```

```js
import { enter } from "./motion-kit.js";

document.querySelectorAll('.pager-box').forEach((box) => {
  const pane = box.querySelector('.pager-pane');
  const texts = [
    'Page 1 · Spring presets and physics parameter table',
    'Page 2 · Asymmetric durations for enter and leave',
    'Page 3 · Frame-by-frame screenshots and reduced motion',
  ];
  let cur = 0;
  box.querySelectorAll('.pager-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      const next = Number(btn.dataset.page);
      if (next === cur) return;
      const dir = next > cur ? 1 : -1;
      cur = next;
      box.style.setProperty('--p', next);
      pane.textContent = texts[next];
      enter(pane, { from: dir > 0 ? 'left' : 'right', distance: 14, feel: 'out' });
    });
  });
});
```

- **Common mistakes**: no matter whether previous or next page is clicked, content always flies in from the same direction; displacement stretched to `100%` of the whole screen, dizzying on continuous paging.
- **Reduced motion**: the page slider goes straight to place and content switches in place.
- **Check**: `--action "click:.pager-btn[data-page='2']" --action "click:.pager-btn[data-page='0']"`. In the frames paging forward slides content lightly from right to left into place, and paging back slides in from the opposite direction.

## Status pill expand

- **Purpose**: origin and feedback. When the compact background-task / call / playback status pill (Dynamic Pill) at the top is clicked or changes state, the same pill surface expands directly with `morphClip()` (or width, height and radius interpolation) into an instant card with action buttons; on collapse it shrinks back to the pill faster.
- **When to use / when not to**: for always-present top-bar states such as recording, export progress, a timer or live connection status; ordinary one-off notifications use a Toast directly and do not need to occupy the top bar permanently.
- **Feel and exact values**: expand with `glide` (about `497ms`, no overshoot), pill radius transitions from `999px` to the panel radius `16px`, and the inner action area fades in `50ms` late; collapse with `morphClip(..., { reverse: true })` (`feel.exit`, duration halved to about `248ms`).
- **How**: align the pill button and the expanded panel to the same top anchor; on open show the panel and call `morphClip(panel, pillBtn, { feel: "glide", radius: 16, fromRadius: 999 })`, on close clip back to the pill size in reverse and then set `hidden`.
- **Code**: 

```html
<div class="island-wrap">
  <button class="island-pill" type="button" aria-expanded="false">
    <span class="island-dot"></span>
    <span>Exporting canvas · 68%</span>
  </button>
  <div class="island-card" role="dialog" aria-label="Export details" hidden>
    <div class="island-row"><strong>Export 4K frame sequence</strong><span>4 seconds left</span></div>
    <div class="island-actions">
      <button class="island-fold" type="button">Collapse pill</button>
    </div>
  </div>
</div>
```

```css
.island-wrap { position: relative; width: 280px; min-height: 96px; display: flex; justify-content: center; align-items: flex-start; padding-top: 6px; }
.island-pill { display: inline-flex; align-items: center; gap: 8px; padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #faf8f1; font: inherit; font-size: 12.5px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.island-pill:active { scale: 0.96; }
.island-dot { width: 8px; height: 8px; border-radius: 50%; background: #4ade80; }
.island-card { position: absolute; top: 6px; left: 10px; right: 10px; padding: 14px; border-radius: 16px; background: #18181b; color: #faf8f1; box-shadow: 0 12px 28px rgba(0,0,0,.22); }
.island-card[hidden] { display: none; }
.island-row { display: flex; justify-content: space-between; font-size: 13px; margin-bottom: 12px; }
.island-row span { color: #a1a1aa; font-size: 12px; }
.island-fold { padding: 5px 12px; border: 0; border-radius: 8px; background: #3f3f46; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.island-fold:active { scale: 0.96; }
```

```js
import { morphClip, press } from "./motion-kit.js";

document.querySelectorAll('.island-wrap').forEach((wrap) => {
  const pill = wrap.querySelector('.island-pill');
  const card = wrap.querySelector('.island-card');
  const fold = wrap.querySelector('.island-fold');
  press(pill, { scale: 0.96 });
  press(fold, { scale: 0.96 });
  const open = async () => {
    if (!card.hidden) return;
    pill.setAttribute('aria-expanded', 'true');
    card.hidden = false;
    await morphClip(card, pill, { feel: 'glide', radius: 16, fromRadius: 999 });
  };
  const close = async () => {
    if (card.hidden) return;
    pill.setAttribute('aria-expanded', 'false');
    await morphClip(card, pill, { feel: 'glide', radius: 16, fromRadius: 999, reverse: true });
    card.hidden = true;
    pill.focus();
  };
  pill.addEventListener('click', open);
  fold.addEventListener('click', close);
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && !card.hidden) close(); });
});
```

- **Common mistakes**: squashing a large card into a flat ellipse with `transform: scale(0.3, 0.2)`, so the corners and inner text are badly distorted; closing with `display: none` and vanishing instantly.
- **Reduced motion**: `morphClip()` automatically degrades to a `200ms` in-place opacity fade in and out.
- **Check**: `--action "click:.island-pill" --action "click:.island-fold"`. In the frames the black pill's edge expands smoothly to the lower left and right into a rounded card, the text stays 1:1 without distortion, and on collapse it shrinks back to the pill center faster.

## Magnetic icon dock

- **Purpose**: feedback and guidance. When the pointer sweeps over a bottom toolbar (Dock), the icon being pointed at and its left and right neighbours are lifted and enlarged smoothly by Gaussian distance, and snap back cleanly after leaving.
- **When to use / when not to**: for canvas tools and a desktop workbench's bottom quick dock (5–8 icons); ordinary top text nav bars or a mobile bottom tab bar should not use magnetic magnification (touch has no hover wandering, and enlarging causes mis-taps).
- **Feel and exact values**: an icon at distance `d` pixels from center scales by `scale = 1 + 0.24 * Math.exp(-(d * d) / 2600)` (max magnification no more than `1.24` times, lift no more than `-5px`); enter and leave use `snap` (`229ms`), and the press-down on click shrinks to `0.94`.
- **How**: use `translate` and `scale` for visual magnification and do not change the icon container's real `width` (so the whole toolbar does not jitter and squeeze sideways as the mouse moves).
- **Code**: 

```html
<div class="dock-bar" role="toolbar" aria-label="Canvas tool dock">
  <button class="dock-item" type="button" aria-label="Select">↖</button>
  <button class="dock-item" type="button" aria-label="Brush">✎</button>
  <button class="dock-item" type="button" aria-label="Crop">⌖</button>
  <button class="dock-item" type="button" aria-label="Layers">❖</button>
</div>
```

```css
.dock-bar { display: inline-flex; align-items: center; gap: 8px; padding: 8px 12px; border: 1px solid #e4e4e7; border-radius: 16px; background: #faf8f1; }
.dock-item { width: 38px; height: 38px; border: 1px solid #d4d4d8; border-radius: 10px; background: #fff; color: #18181b; font-size: 16px; display: grid; place-items: center; cursor: pointer; transform-origin: center bottom; translate: 0 var(--dy, 0px); scale: var(--sc, 1); transition: translate var(--spring-snap-duration) var(--spring-snap), scale var(--spring-snap-duration) var(--spring-snap), background-color 150ms var(--ease-out); }
.dock-item:hover { background: #18181b; color: #fff; --sc: 1.22; --dy: -4px; }
.dock-item:active { scale: 0.94; translate: 0 0; transition: scale 90ms var(--ease-out); }
@media (hover: none), (prefers-reduced-motion: reduce) { .dock-item, .dock-item:hover { translate: 0 0 !important; scale: 1 !important; transition: none; } }
```

```js
document.querySelectorAll('.dock-bar').forEach((bar) => {
  const items = [...bar.querySelectorAll('.dock-item')];
  bar.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch' || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    items.forEach((el) => {
      const r = el.getBoundingClientRect();
      const d = e.clientX - (r.left + r.width / 2);
      const w = Math.exp(-(d * d) / 2600);
      el.style.setProperty('--sc', (1 + 0.24 * w).toFixed(3));
      el.style.setProperty('--dy', `${(-5 * w).toFixed(1)}px`);
    });
  });
  bar.addEventListener('pointerleave', () => {
    items.forEach((el) => {
      el.style.removeProperty('--sc');
      el.style.removeProperty('--dy');
    });
  });
});
```

- **Common mistakes**: changing `width/height` directly in `pointermove` so neighbouring icons are pushed around and the user cannot hit the intended button; a magnification above `1.8` times that covers the canvas above.
- **Reduced motion**: lock `scale: 1; translate: 0 0`, and hover only changes background and icon color contrast.
- **Check**: `--action "hover:.dock-item:nth-child(2)" --action "unhover" --action "click:.dock-item:nth-child(2)"`. In the frames the 2nd icon rises and enlarges smoothly on hover with neighbours moving slightly in step, and drops back cleanly after leaving.
