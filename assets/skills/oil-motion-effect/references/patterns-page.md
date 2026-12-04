# Page transition motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Same-page view transition](#same-page-view-transition)
- [Cross-page view transition](#cross-page-view-transition)
- [Mask transition](#mask-transition)
- [List to detail](#list-to-detail)
- [Restore position on back](#restore-position-on-back)

## Same-page view transition

- **Purpose**: origin. When switching tabs, filters or layout modes within one page, shows clearly that before and after are the same workspace.
- **Feel**: shared container morph with `flow` (or `320ms --ease-out`); old view exits with `160ms --ease-exit`.
- **How**: prefer `document.startViewTransition()`, giving the same object before and after a unique `view-transition-name`; browsers without View Transitions take a class-based fallback: the old view shifts `-10px` toward the switch direction and fades out, the new one slides in from `10px` (`--spring-flow`). The whole switch stays within `450ms`.
- **Code**:

```html
<div class="spa-view" data-tab="board">
  <div class="spa-bar"> <button class="spa-btn" type="button" data-to="board">Board</button> <button class="spa-btn" type="button" data-to="table">Table</button> </div> <div class="spa-stage"> <div class="spa-pane pane-board">Board view: 3 columns of tasks in progress</div> <div class="spa-pane pane-table">Table view: 12 rows of ticket details</div> </div>
</div>
```

```css
.spa-view { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.spa-bar { display: flex; gap: 6px; margin-bottom: 10px; }
.spa-btn { padding: 6px 12px; border: 1px solid #e4e4e7; border-radius: 7px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 150ms var(--ease-out), color 150ms var(--ease-out); }
.spa-btn:active { scale: 0.96; }
.spa-view[data-tab="board"] .spa-btn[data-to="board"], .spa-view[data-tab="table"] .spa-btn[data-to="table"] { background: #18181b; color: #fff; border-color: #18181b; }
.spa-stage { display: grid; padding: 14px; border-radius: 8px; background: #f4f4f5; overflow: hidden; }
.spa-pane { grid-area: 1 / 1; opacity: 0; translate: 10px 0; pointer-events: none; transition: opacity 150ms var(--ease-exit), translate 150ms var(--ease-exit); }
.spa-view[data-tab="board"] .pane-board { translate: -10px 0; }
.spa-view[data-tab="board"] .pane-board, .spa-view[data-tab="table"] .pane-table { opacity: 1; translate: 0 0; pointer-events: auto; transition: opacity 240ms var(--ease-out), translate var(--spring-flow-duration) var(--spring-flow); }
@media (prefers-reduced-motion: reduce) { .spa-pane { translate: 0 0; transition: opacity 120ms var(--ease-out); } }
```

```js
document.querySelectorAll('.spa-view').forEach((view) => {
  view.querySelectorAll('.spa-btn').forEach((btn) => {
    btn.addEventListener('click', () => { view.dataset.tab = btn.dataset.to; });
  });
});
```

- **Common mistakes**: switching a secondary tab flashes the whole screen white or plays an `800ms` grand transition; old and new views moving opposite to the tab order.
- **Reduced motion**: replace the view directly or keep only a `120ms` opacity transition.
- **Check**: `--action "click:.spa-btn[data-to='table']"`. In the frames the board retreats left, the table follows smoothly from the right, and the frame stays stable.
- **Reference**: [Chrome View Transitions docs](https://developer.chrome.com/docs/web-platform/view-transitions) on same-page state switches and fallbacks.

## Cross-page view transition

- **Purpose**: origin. Keeps spatial continuity of the top bar and hero element when navigating in a multi-page app (MPA).
- **Feel**: whole-page advance `360ms --ease-out`, old page exits `220ms --ease-exit`.
- **How**: declare `@view-transition { navigation: auto; }` in the stylesheets of both same-origin pages, giving the persistent top bar and the clicked cover image the same `view-transition-name`. For browsers without cross-page View Transitions and for external links, do not intercept clicks or fake a slow white fade with JS; use the browser's fastest native navigation directly.
- **Code**:

```html
<div class="mpa-sim" data-page="list">
  <header class="mpa-nav"><span>Docs center</span><span class="mpa-crumb">/ Overview</span></header> <div class="mpa-body"> <div class="mpa-screen screen-list"> <p>Page one: API authentication guide</p> <button class="mpa-go" type="button">Next chapter →</button> </div> <div class="mpa-screen screen-next"> <p>Page two: Webhook signature verification</p> <button class="mpa-back" type="button">← Previous chapter</button> </div> </div>
</div>
```

```css
@view-transition { navigation: auto; }
.mpa-sim { width: 300px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.mpa-nav { display: flex; gap: 6px; padding: 10px 14px; border-bottom: 1px solid #e4e4e7; background: #fafafa; font-size: 13px; }
.mpa-body { display: grid; padding: 14px; }
.mpa-screen { grid-area: 1 / 1; opacity: 0; translate: 12px 0; pointer-events: none; transition: opacity 180ms var(--ease-exit), translate 180ms var(--ease-exit); }
.screen-list { translate: -12px 0; }
.mpa-sim[data-page="list"] .screen-list, .mpa-sim[data-page="next"] .screen-next { opacity: 1; translate: 0 0; pointer-events: auto; transition: opacity 280ms var(--ease-out), translate 360ms var(--ease-out); }
.mpa-go, .mpa-back { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.mpa-go:active, .mpa-back:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { @view-transition { navigation: none; } .mpa-screen { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.mpa-sim').forEach((sim) => {
  sim.querySelector('.mpa-go').addEventListener('click', () => { sim.dataset.page = 'next'; sim.querySelector('.mpa-crumb').textContent = '/ Signatures'; });
  sim.querySelector('.mpa-back').addEventListener('click', () => { sim.dataset.page = 'list'; sim.querySelector('.mpa-crumb').textContent = '/ Overview'; });
});
```

- **Common mistakes**: forcing `body` to fade to white in `beforeunload`, so users pressing back get stuck on a blank screen.
- **Reduced motion**: turn off `@view-transition`; pages switch directly.
- **Check**: `--action "click:.mpa-go" --action "click:.mpa-back"`. In the frames the top bar does not move; only the body below slides in by forward and back direction.

## Mask transition

- **Purpose**: brand and origin. When the two pages are structurally unrelated, a curtain sweeps across for a clean scene change.
- **Feel**: mask sweeps in `220ms --ease-in-out`; mask sweeps out `260ms --ease-out`, total at most `480ms`.
- **How**: a solid mask closes left to right with `scaleX(0 → 1)` (`transform-origin: left`); the moment it covers everything, switch the content below, then move `transform-origin` to `right` and shrink back to `scaleX(0)` to reveal the new page. Ordinary high-frequency back-office switches do not use a mask transition; keep it for brand features or large mode switches.
- **Code**:

```html
<div class="wipe-stage" data-scene="a">
  <div class="wipe-curtain" aria-hidden="true"></div> <div class="wipe-content"> <strong class="wipe-title">Create mode: canvas editing</strong> <button class="wipe-switch" type="button">Switch to presentation mode</button> </div>
</div>
```

```css
.wipe-stage { position: relative; width: 300px; padding: 16px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.wipe-curtain { position: absolute; inset: 0; z-index: 2; background: #18181b; pointer-events: none; transform-origin: left center; scale: 0 1; transition: scale 220ms var(--ease-in-out); }
.wipe-stage[data-wiping="in"] .wipe-curtain { scale: 1 1; transform-origin: left center; }
.wipe-stage[data-wiping="out"] .wipe-curtain { scale: 0 1; transform-origin: right center; transition: scale 240ms var(--ease-out); }
.wipe-content { display: flex; justify-content: space-between; align-items: center; }
.wipe-switch { padding: 7px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.wipe-switch:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .wipe-curtain { display: none; } }
```

```js
document.querySelectorAll('.wipe-stage').forEach((stage) => {
  const title = stage.querySelector('.wipe-title'), curtain = stage.querySelector('.wipe-curtain');
  stage.querySelector('.wipe-switch').addEventListener('click', () => { stage.dataset.wiping = 'in'; curtain.addEventListener('transitionend', () => { const next = stage.dataset.scene !== 'b'; stage.dataset.scene = next ? 'b' : 'a'; title.textContent = next ? 'Presentation mode: full-screen demo' : 'Create mode: canvas editing'; stage.dataset.wiping = 'out'; }, { once: true }); });
});
```

- **Common mistakes**: pausing half a second on a logo once the curtain covers the screen; three or four colored stripes sweeping in turn for 1.5 seconds.
- **Reduced motion**: hide the curtain layer; clicking replaces the scene content directly.
- **Check**: `--action "click:.wipe-switch"`. In the frames the curtain closes from the left, the text is swapped at the midpoint, and it withdraws smoothly to the right.

## List to detail

- **Purpose**: origin. The clicked item itself grows into the detail hero while the rest quietly gives way.
- **Feel**: hero relay with `glide`; the detail body fades in `50ms` later with `200ms --ease-out`; folding back with `260ms --ease-exit`.
- **How**: the detail panel expands to full width from the vertical position of the clicked row (with `transform-origin` set), keeping the same title and number continuous. Keep a fallback: on rapid repeated clicks or pressing back midway, cancel the unfinished transition and land directly.
- **Code**:

```html
<div class="master-detail" data-active="none">
  <div class="md-list">
    <button class="md-row" type="button" data-item="1"><span>#104 Payment callback timeout investigation</span><span>View →</span></button>
    <button class="md-row" type="button" data-item="2"><span>#105 Export report header alignment</span><span>View →</span></button>
  </div>
  <div class="md-detail" hidden>
    <strong class="md-title">#104 Payment callback timeout investigation</strong>
    <p>Added 3-second idempotent retries and alert logs at the gateway.</p>
    <button class="md-close" type="button">← Back to list</button>
  </div>
</div>
```

```css
.master-detail { position: relative; width: 300px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.md-list { display: grid; gap: 8px; transition: opacity 150ms var(--ease-exit); }
.md-row { display: flex; justify-content: space-between; padding: 10px 12px; border: 1px solid #e4e4e7; border-radius: 8px; background: #fafafa; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.md-row:active { scale: 0.98; }
.md-detail { position: absolute; inset: 12px; padding: 12px; border-radius: 8px; background: #fff; }
.md-detail[hidden] { display: none; }
.md-close { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.md-close:active { scale: 0.96; }
.master-detail[data-active="open"] .md-list { opacity: 0; pointer-events: none; }
```

```js
import { exit, flip } from "./motion-kit.js";

document.querySelectorAll('.master-detail').forEach((box) => {
  const title = box.querySelector('.md-title');
  const detail = box.querySelector('.md-detail');
  box.querySelectorAll('.md-row').forEach((row) => {
    row.addEventListener('click', () => {
      title.textContent = row.firstElementChild.textContent;
      box.dataset.active = 'open';
      detail.hidden = false;
      flip(detail, row, { feel: 'glide' });
    });
  });
  box.querySelector('.md-close').addEventListener('click', () => {
    box.dataset.active = 'none';
    exit(detail, { to: 'down', distance: 6, scale: 0.96 });
  });
});
```

- **Common mistakes**: whether the first or last row is clicked, the detail bursts out of `scale(0)` in the screen center; going back replays the list entrance from item 1.
- **Reduced motion**: list and detail swap opacity in place over `120ms`.
- **Check**: `--action "click:.md-row" --action "click:.md-close"`. In the frames the clicked row expands upward into a detail card and folds back quickly into the list on back.

## Restore position on back

- **Purpose**: origin and guidance. Going back from detail to list returns straight to the row just left, with one soft highlight confirmation.
- **Feel**: detail exit `180ms --ease-exit`; confirmation pulse on the original row's background `450ms --ease-out`.
- **How**: record the scroll offset `scrollTop` and the clicked row ID before entering detail; on back restore `scrollTop` at once (no slow smooth scroll making users watch a full-screen rewind), then shrink the detail panel back to that row's position and briefly light the row's border or light background (fading back to normal within `450ms`), helping the eye pick up where it left off.
- **Code**:

```html
<div class="restore-demo" data-mode="detail">
  <div class="restore-list"> <div class="restore-item">Item 18: routine inspection record</div> <div class="restore-item is-anchor">Item 19: the anchor item just viewed</div> </div> <div class="restore-sheet"> <p>Item 19 detail: verified</p> <button class="restore-back" type="button">Back and locate the original row</button> </div>
</div>
```

```css
.restore-demo { position: relative; width: 300px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.restore-list { display: grid; gap: 8px; }
.restore-item { padding: 10px 12px; border: 1px solid #e4e4e7; border-radius: 8px; background: #fafafa; transition: background-color 450ms var(--ease-out), border-color 450ms var(--ease-out); }
.restore-demo[data-mode="list"] .is-anchor { background: #fef9c3; border-color: #facc15; }
.restore-sheet { position: absolute; inset: 12px; padding: 12px; border-radius: 8px; background: #18181b; color: #fff; opacity: 0; scale: 0.96; translate: 8px 0; pointer-events: none; transition: opacity 180ms var(--ease-exit), scale 180ms var(--ease-exit), translate 180ms var(--ease-exit); }
.restore-demo[data-mode="detail"] .restore-sheet { opacity: 1; scale: 1; translate: 0 0; pointer-events: auto; transition: opacity 220ms var(--ease-out), scale var(--spring-glide-duration) var(--spring-glide), translate var(--spring-glide-duration) var(--spring-glide); }
.restore-back { padding: 6px 12px; border: 0; border-radius: 7px; background: #fff; color: #18181b; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.restore-back:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .restore-sheet { scale: 1; translate: 0 0; } }
```

```js
document.querySelectorAll('.restore-demo').forEach((demo) => {
  const anchor = demo.querySelector('.is-anchor');
    demo.querySelector('.restore-back').addEventListener('click', () => { demo.dataset.mode = 'list'; setTimeout(() => { anchor.style.backgroundColor = '#fafafa'; anchor.style.borderColor = '#e4e4e7'; }, 350);
  });
});
```

- **Common mistakes**: after back the list jumps to item 1 at the top, and users have to scroll three screens again to find their place; or `scrollTo({ behavior: 'smooth' })` takes a dizzying second to scroll back.
- **Reduced motion**: scroll position lands at once, the detail fades out directly, and the original row's light highlight fades back.
- **Check**: `--action "click:.restore-back"`. In the frames the detail layer withdraws quickly, and the list below is already in place at item 19 with a soft background hint.
