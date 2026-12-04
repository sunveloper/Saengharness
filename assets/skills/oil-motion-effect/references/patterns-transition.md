# State switch motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Expand and collapse](#expand-and-collapse)
- [Modal dialog](#modal-dialog)
- [Bottom sheets and drawers](#bottom-sheets-and-drawers)
- [Toast](#toast)
- [List add, remove and reorder](#list-add-remove-and-reorder)
- [Card expands into detail](#card-expands-into-detail)
- [Icon morph](#icon-morph)
- [Light and dark switch](#light-and-dark-switch)
- [Search box expand](#search-box-expand)

## Expand and collapse

- **Purpose**: origin. Make it clear the hidden content is pushed open from below the title, not flashed in from nowhere.
- **Feel**: expand with `glide`; collapse with `--ease-exit` 200ms.
- **How**: browsers supporting `interpolate-size: allow-keywords` can transition `height: 0` to `auto` directly; the general fallback uses an outer `display: grid` transitioning `grid-template-rows` from `0fr` to `1fr`, with `overflow: hidden` on the inner element. The content also transitions from `opacity: 0; translate: 0 -4px` into place, and the arrow on the right rotates `180deg`. Collapse is faster than expand.
- **Code**: 

```html
<div class="acc" data-open="false">
  <button class="acc-head" type="button" aria-expanded="false"> <span>Invoice and billing settings</span><span class="acc-arrow" aria-hidden="true">▾</span> </button> <div class="acc-grid"><div class="acc-inner"><p class="acc-body">Supports regular and special VAT invoices; after submit they are sent automatically to the linked email.</p></div></div>
</div>
```

```css
.acc { width: 320px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; }
.acc-head { display: flex; justify-content: space-between; width: 100%; padding: 12px 14px; border: 0; background: none; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.acc-head:active { scale: 0.985; } .acc-arrow { transition: rotate var(--spring-snap-duration) var(--spring-snap); }
.acc-grid { display: grid; grid-template-rows: 0fr; transition: grid-template-rows 200ms var(--ease-exit); } .acc-inner { overflow: hidden; }
.acc-body { margin: 0; padding: 0 14px 12px; color: #52525b; opacity: 0; translate: 0 -4px; transition: opacity 140ms var(--ease-exit), translate 140ms var(--ease-exit); }
.acc[data-open="true"] .acc-arrow { rotate: 180deg; }
.acc[data-open="true"] .acc-grid { grid-template-rows: 1fr; transition: grid-template-rows var(--spring-glide-duration) var(--spring-glide); }
.acc[data-open="true"] .acc-body { opacity: 1; translate: 0 0; transition: opacity 220ms 40ms var(--ease-out), translate 220ms 40ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .acc-arrow, .acc-grid, .acc-body { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.acc').forEach((acc) => {
  const btn = acc.querySelector('.acc-head');
    btn.addEventListener('click', () => { const next = acc.dataset.open !== 'true'; acc.dataset.open = next; btn.setAttribute('aria-expanded', next);
  });
});
```

- **Common mistakes**: transitioning `max-height: 999px` so the first half of the collapse is dead waiting; text fully lit and cut off before the container has opened.
- **Reduced motion**: expand and collapse directly, with no height or displacement transition.
- **Check**: `--action "click:.acc-head"`. In the frames the outer frame pushes open smoothly, the body text appears half a beat later, and the arrow flips in sync.

## Modal dialog

- **Purpose**: guidance and origin. Gather focus on the current decision, and hand the page back cleanly on close.
- **Feel**: open with `glide` (or `240ms --ease-out`); close with `160ms --ease-exit`.
- **How**: the backdrop layer only changes opacity; the dialog panel goes from `scale: 0.96; translate: 0 8px; opacity: 0` to `1`. Modern browsers can pair `@starting-style` with a native `<dialog>` for initial values; the general approach keeps a class name or `data-open` transition and, on close, waits `160ms` for the animation to finish before hiding.
- **Code**: 

```html
<button class="modal-open" type="button">New project</button>
  <div class="modal-layer" data-open="false" role="dialog" aria-modal="true" aria-label="New project"> <div class="modal-card"> <strong>New project</strong> <p>After creating, configure member permissions in the workspace.</p> <button class="modal-close" type="button">Cancel</button> </div>
</div>
```

```css
.modal-open, .modal-close { padding: 8px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.modal-open:active, .modal-close:active { scale: 0.97; }
.modal-layer { position: fixed; inset: 0; z-index: 40; display: grid; place-items: center; background: rgba(9,9,11,.45); opacity: 0; visibility: hidden; pointer-events: none; transition: opacity 160ms var(--ease-exit), visibility 0s 160ms; }
.modal-card { width: 300px; padding: 18px; border-radius: 12px; background: #fff; box-shadow: 0 20px 40px rgba(0,0,0,.18); opacity: 0; scale: 0.96; translate: 0 8px; transition: opacity 150ms var(--ease-exit), scale 150ms var(--ease-exit), translate 150ms var(--ease-exit); }
.modal-layer[data-open="true"] { opacity: 1; visibility: visible; pointer-events: auto; transition: opacity 220ms var(--ease-out), visibility 0s; }
.modal-layer[data-open="true"] .modal-card { opacity: 1; scale: 1; translate: 0 0; transition: opacity 220ms var(--ease-out), scale var(--spring-glide-duration) var(--spring-glide), translate var(--spring-glide-duration) var(--spring-glide); }
@media (prefers-reduced-motion: reduce) { .modal-card { scale: 1; translate: 0 0; } }
```

```js
document.querySelectorAll('.modal-open').forEach((btn) => {
  const layer = btn.nextElementSibling;
  btn.addEventListener('click', () => { layer.dataset.open = 'true'; });
  layer.querySelector('.modal-close').addEventListener('click', () => { layer.dataset.open = 'false'; });
});
```

- **Common mistakes**: dropping in from `scale(0)` or `-100px` at the top; a large panel with a highly bouncy spring so the whole dialog wobbles; closing with `display: none` so it vanishes in a flash.
- **Reduced motion**: drop the panel scale and rise, keeping only a `150ms` fade of backdrop and panel.
- **Check**: `--action "click:.modal-open" --action "click:.modal-close"`. In the frames backdrop and panel appear together, the panel rises slightly and settles without overshoot.

## Bottom sheets and drawers

- **Purpose**: origin. Make clear which screen edge the drawer enters and leaves by, keeping the sense of spatial direction.
- **Feel**: slide in with `glide`; slide out with `200ms --ease-exit`.
- **How**: this card is a panel opened and closed by a button. For hand-dragging or multi-detent docking use [Draggable snapping bottom sheet](patterns-gesture.md#draggable-snapping-bottom-sheet) instead, and use only one of the two approaches per panel: `drag()` writes displacement into inline style, which overrides this card's `data-open` CSS toggle. Return the way it came: a bottom sheet slides from `translate: 0 100%` to `0 0`, a right drawer from `100% 0` to `0 0`. Use `glide` (a no-overshoot damped spring that covers most of the travel in the first `250ms`) with no gap showing at the bottom edge; on close use an accelerating curve to leave quickly.
- **Code**: 

```html
<button class="sheet-open" type="button">Filters</button>
  <div class="sheet-wrap" data-open="false"> <div class="sheet-mask"></div> <aside class="sheet-panel" aria-label="Filters"> <div class="sheet-handle"></div> <p>Filter by update time and owner</p> <button class="sheet-close" type="button">Done</button> </aside>
</div>
```

```css
.sheet-open, .sheet-close { padding: 8px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sheet-open:active, .sheet-close:active { scale: 0.97; }
.sheet-wrap { position: fixed; inset: 0; z-index: 35; pointer-events: none; visibility: hidden; transition: visibility 0s 200ms; }
.sheet-mask { position: absolute; inset: 0; background: rgba(0,0,0,.35); opacity: 0; transition: opacity 180ms var(--ease-exit); }
.sheet-panel { position: absolute; inset-inline: 0; bottom: 0; padding: 12px 20px 20px; border-radius: 16px 16px 0 0; background: #fff; box-shadow: 0 -8px 30px rgba(0,0,0,.12); translate: 0 100%; transition: translate 200ms var(--ease-exit), opacity 180ms var(--ease-exit); }
.sheet-handle { width: 36px; height: 4px; margin: 0 auto 10px; border-radius: 99px; background: #d4d4d8; }
.sheet-wrap[data-open="true"] { pointer-events: auto; visibility: visible; transition: visibility 0s; }
.sheet-wrap[data-open="true"] .sheet-mask { opacity: 1; transition: opacity 240ms var(--ease-out); }
.sheet-wrap[data-open="true"] .sheet-panel { translate: 0 0; transition: translate var(--spring-glide-duration) var(--spring-glide); }
@media (prefers-reduced-motion: reduce) { .sheet-panel { translate: 0 0; opacity: 0; } .sheet-wrap[data-open="true"] .sheet-panel { opacity: 1; transition: opacity 150ms var(--ease-out); } }
```

```js
document.querySelectorAll('.sheet-open').forEach((btn) => {
  const wrap = btn.nextElementSibling;
  btn.addEventListener('click', () => { wrap.dataset.open = 'true'; });
  wrap.querySelector('.sheet-close').addEventListener('click', () => { wrap.dataset.open = 'false'; });
});
```

- **Common mistakes**: a drawer with an overshoot spring that exposes a white gap at the bottom edge; rising from below on open but fading in place on close; animating the `bottom` property and causing reflow.
- **Reduced motion**: the panel stays fixed in place at the bottom and only fades in and out.
- **Check**: `--action "click:.sheet-open" --action "click:.sheet-close"`. In the frames it rises quickly in the first few frames and brakes smoothly in the second half; close is faster than open.
- **Reference**: [60fps.design](https://60fps.design), the damped deceleration trajectory of the native iOS bottom sheet.

## Toast

- **Purpose**: feedback and guidance. Report a background result without interrupting the current operation.
- **Feel**: slide in with `glide`; slide out with `260ms --ease-exit`.
- **How**: slide in `12px` from the docked edge, from `scale: 0.96; opacity: 0` to `1`. When a new message arrives, the old ones make room with `translate` up or down. On auto-dismiss or close, retreat `8px` toward the screen edge and fade out.
- **Code**: 

```html
<button class="toast-trigger" type="button">Archive email</button>
<div class="toast-host" aria-live="polite">
  <div class="toast-item" hidden><span>1 email archived</span><button class="toast-undo" type="button">Undo</button></div>
</div>
```

```css
.toast-trigger, .toast-undo { padding: 7px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.toast-trigger:active, .toast-undo:active { scale: 0.97; }
.toast-host { position: fixed; right: 20px; bottom: 20px; z-index: 45; }
.toast-item { display: flex; align-items: center; gap: 12px; padding: 10px 14px; border-radius: 10px; background: #18181b; color: #fff; box-shadow: 0 10px 25px rgba(0,0,0,.18); }
.toast-item[hidden] { display: none; }
.toast-item .toast-undo { background: #3f3f46; padding: 4px 10px; font-size: 13px; }
```

```js
import { enter, exit } from "./motion-kit.js";

document.querySelectorAll('.toast-trigger').forEach((btn) => {
  const item = btn.nextElementSibling.querySelector('.toast-item');
  btn.addEventListener('click', () => enter(item, { from: 'up', distance: 12, scale: 0.96, feel: 'glide' }));
  item.querySelector('.toast-undo').addEventListener('click', () => exit(item, { to: 'down', distance: 8, scale: 0.96 }));
});
```

- **Common mistakes**: flying across half the screen from the very top down to the bottom; writing only "Success" without saying what was done; an exit animation as long as `500ms` that blocks the buttons beneath.
- **Reduced motion**: fade in and out at the docked position, with no displacement or scale.
- **Check**: `--action "click:.toast-trigger" --action "click:.toast-undo"`. In the frames the toast floats up a short distance against the bottom-right corner and is quickly taken away after Undo.
- **Reference**: [Emil Kowalski's Sonner design retrospective](https://emilkowal.ski/ui/building-a-toast-component), on handling short displacement and stacked make-room.

## List add, remove and reorder

- **Purpose**: origin. Distinguish which item left, which arrived, and which only shifted to fill the gap.
- **Feel**: removed items exit with `260ms --ease-exit`; the others filling the gap and new items entering use `glide`.
- **How**: keep leaving, joining and staying separate: the removed item drifts `12px` in the direction of the action, shrinks to `0.96` and fades out; staying items slide to their new position with FLIP (record the old `top`, compute the difference into `translate`, transition back to `0` next frame); new items fade in from `0.96`.
- **Code**: 

```html
<div class="todo-box">
  <button class="todo-add" type="button">Add item</button> <ul class="todo-list"> <li class="todo-row"><span>Check API fields</span><button class="todo-del" type="button">Delete</button></li> <li class="todo-row"><span>Regression-test mobile viewport</span><button class="todo-del" type="button">Delete</button></li> </ul>
</div>
```

```css
.todo-add, .todo-del { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.todo-add:active, .todo-del:active { scale: 0.96; }
.todo-list { list-style: none; margin: 10px 0 0; padding: 0; width: 280px; display: grid; gap: 8px; }
.todo-row { display: flex; justify-content: space-between; align-items: center; padding: 10px 12px; border: 1px solid #e4e4e7; border-radius: 9px; background: #fff; }
```

```js
import { enter, exit, measure, flip } from "./motion-kit.js";

document.querySelectorAll('.todo-box').forEach((box) => {
  const list = box.querySelector('.todo-list');
  box.querySelector('.todo-add').addEventListener('click', () => {
    const li = list.firstElementChild.cloneNode(true);
    li.querySelector('span').textContent = 'New check item';
    list.appendChild(li);
    enter(li, { from: 'up', distance: 8, scale: 0.96, feel: 'glide' });
  });
  list.addEventListener('click', async (e) => {
    const row = e.target.closest('.todo-del')?.closest('.todo-row');
    if (!row || list.children.length <= 1) return;
    const rest = [...list.children].filter((el) => el !== row);
    await exit(row, { to: 'right', distance: 12, scale: 0.96 });
    const firsts = new Map(rest.map((el) => [el, measure(el)]));
    row.remove();
    rest.forEach((el) => flip(el, firsts.get(el), { feel: 'glide' }));
  });
});
```

- **Common mistakes**: after deleting a row, all rows below jump up one step stiffly; on reorder the whole list fades out and in, flickering the entire screen.
- **Reduced motion**: after the removed item fades out, the others drop into place directly, with no gap-filling slide.
- **Check**: `--action "click:.todo-del"`. In the frames the clicked row slides out to the right and fades, and the next row moves up smoothly to fill the gap.

## Card expands into detail

- **Purpose**: origin. Let users see that the detail panel is the very card they just tapped growing out, not a separate page.
- **Feel**: the outer frame morph uses `glide`; the extra text fades in `50ms` later with `180ms --ease-out`.
- **How**: when only the shape changes, do not crossfade. Transition the outer frame from summary size to expanded size with FLIP or `scale/translate`; the title and hero image stay the same nodes and move along, and the extra body that appears after expansion fades in `50
- **Code**: 

```html
<div class="expand-card" data-expanded="false">
  <div class="expand-head"> <strong>Weekly report auto-summary</strong> <button class="expand-toggle" type="button">Expand details</button> </div> <div class="expand-extra"><p>Every day at 18:00 it pulls merge records and production alerts and sends a summary to the group chat.</p></div>
</div>
```

```css
.expand-card { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; transform-origin: top left; scale: 1; transition: scale var(--spring-glide-duration) var(--spring-glide), box-shadow 220ms var(--ease-out); }
.expand-head { display: flex; justify-content: space-between; align-items: center; }
.expand-toggle { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.expand-toggle:active { scale: 0.96; }
.expand-extra { display: grid; grid-template-rows: 0fr; transition: grid-template-rows 180ms var(--ease-exit); }
.expand-extra p { overflow: hidden; margin: 0; padding-top: 0; color: #52525b; opacity: 0; translate: 0 -4px; transition: opacity 100ms var(--ease-exit), translate 100ms var(--ease-exit), padding-top 180ms var(--ease-exit); }
.expand-card[data-expanded="true"] { scale: 1.02; box-shadow: 0 12px 28px rgba(0,0,0,.12); }
.expand-card[data-expanded="true"] .expand-extra { grid-template-rows: 1fr; transition: grid-template-rows var(--spring-glide-duration) var(--spring-glide); }
.expand-card[data-expanded="true"] .expand-extra p { padding-top: 10px; opacity: 1; translate: 0 0; transition: opacity 180ms 50ms var(--ease-out), translate 180ms 50ms var(--ease-out), padding-top var(--spring-glide-duration) var(--spring-glide); }
@media (prefers-reduced-motion: reduce) { .expand-card, .expand-card[data-expanded="true"], .expand-extra, .expand-extra p { scale: 1; translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.expand-card').forEach((card) => {
  const btn = card.querySelector('.expand-toggle');
    btn.addEventListener('click', () => { const next = card.dataset.expanded !== 'true'; card.dataset.expanded = next; btn.textContent = next ? 'Collapse' : 'Expand details';
  });
});
```

- **Common mistakes**: building the small card and the large card as two DOMs crossfaded, so middle frames show two misaligned ghosted titles.
- **Reduced motion**: switch the expanded size and extra paragraph directly, with no scale or displacement.
- **Check**: `--action "click:.expand-toggle"`. In the frames there is always only one title, and the detail paragraph follows right after the frame opens.

## Icon morph

- **Purpose**: feedback and origin. Let the menu bars and the close cross, play and pause, read as the same button through a stroke relay.
- **Feel**: `snap`.
- **How**: if two states in one button can share lines (such as a hamburger menu turning into a close cross), give the lines `translate` and `rotate` directly; when the shapes are entirely different (such as play to pause, volume to mute), the old icon shrinks to `0.85`, turns `15deg` clockwise and fades out, and the new icon turns from `0.85` and `-15deg` counterclockwise upright and fades in.
- **Code**: 

```html
<button class="morph-btn" type="button" aria-expanded="false" aria-label="Toggle menu">
  <span class="morph-line line-top"></span> <span class="morph-line line-mid"></span> <span class="morph-line line-bot"></span>
</button>
```

```css
.morph-btn { position: relative; width: 38px; height: 38px; border: 1px solid #e4e4e7; border-radius: 9px; background: #fff; cursor: pointer; transition: scale 100ms var(--ease-out); }
.morph-btn:active { scale: 0.94; }
.morph-line { position: absolute; left: 10px; width: 16px; height: 2px; border-radius: 2px; background: #18181b; transform-origin: center; transition: translate var(--spring-snap-duration) var(--spring-snap), rotate var(--spring-snap-duration) var(--spring-snap), opacity 120ms var(--ease-out); }
.line-top { top: 12px; }
.line-mid { top: 17px; }
.line-bot { top: 22px; }
.morph-btn[aria-expanded="true"] .line-top { translate: 0 5px; rotate: 45deg; }
.morph-btn[aria-expanded="true"] .line-mid { opacity: 0; }
.morph-btn[aria-expanded="true"] .line-bot { translate: 0 -5px; rotate: -45deg; }
@media (prefers-reduced-motion: reduce) { .morph-line { transition: none; } }
```

```js
document.querySelectorAll('.morph-btn').forEach((btn) => {
  btn.addEventListener('click', () => btn.setAttribute('aria-expanded', btn.getAttribute('aria-expanded') !== 'true'));
});
```

- **Common mistakes**: showy `360deg` or `720deg` rotations; two icon layers staying half-transparent together for so long they stack into a dark smudge.
- **Reduced motion**: switch the lines straight to the target angle without playing the rotation.
- **Check**: `--action "click:.morph-btn" --action "spam:.morph-btn"`. In the frames the top and bottom lines move toward the center and cross into a cross; on rapid clicks it reverses mid-way at any moment.
- **Reference**: [Rauno Freiberg Interaction Design](https://rauno.me/craft/interaction-design), a breakdown of same-position icon relay morphs.

## Light and dark switch

- **Purpose**: feedback. Make a whole-page color change read as a clear switch, without dropping frames from hundreds of nodes each transitioning.
- **Feel**: the icon switch uses `snap`; background and text colors uniformly `180ms --ease-out`.
- **How**: when switching theme, do not leave `transition: background-color, color` on every element of the page permanently. Only for the `200ms` of the click add a `.theme-switching` class to the container, or use the View Transitions API for one snapshot transition; the sun and moon icons in the button do a short up-and-down relay (`translate: 0 10px` and `0 -10px`).
- **Code**: 

```html
<div class="theme-stage" data-theme="light">
  <button class="theme-btn" type="button" aria-label="Toggle light and dark"> <span class="theme-ico ico-sun">☀</span> <span class="theme-ico ico-moon" aria-hidden="true">☾</span> </button> <span class="theme-label">Day mode</span>
</div>
```

```css
.theme-stage { display: inline-flex; align-items: center; gap: 12px; padding: 12px 16px; border-radius: 12px; border: 1px solid #e4e4e7; background: #fff; color: #18181b; transition: background-color 180ms var(--ease-out), color 180ms var(--ease-out), border-color 180ms var(--ease-out); }
.theme-stage[data-theme="dark"] { background: #18181b; color: #f4f4f5; border-color: #3f3f46; }
.theme-btn { display: inline-grid; place-items: center; width: 34px; height: 34px; overflow: hidden; border: 1px solid currentColor; border-radius: 8px; background: none; color: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.theme-btn:active { scale: 0.94; }
.theme-ico { grid-area: 1 / 1; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.ico-moon { opacity: 0; translate: 0 10px; }
.theme-stage[data-theme="dark"] .ico-sun { opacity: 0; translate: 0 -10px; }
.theme-stage[data-theme="dark"] .ico-moon { opacity: 1; translate: 0 0; }
@media (prefers-reduced-motion: reduce) { .theme-stage, .theme-ico { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.theme-stage').forEach((stage) => {
  stage.querySelector('.theme-btn').addEventListener('click', () => {
    const dark = stage.dataset.theme !== 'dark'; stage.dataset.theme = dark ? 'dark' : 'light'; stage.querySelector('.theme-label').textContent = dark ? 'Night mode' : 'Day mode';
  });
});
```

- **Common mistakes**: writing `* { transition: background-color .3s, color .3s }` so tables and long lists make the whole page stutter on switch and regions change color out of sync.
- **Reduced motion**: switch colors and icons directly, with no slide in or out.
- **Check**: `--action "click:.theme-btn"`. In the frames the sun retreats upward and the moon rises from below, and background and text change color in sync without afterimage.

## Search box expand

- **Purpose**: origin and guidance. The search icon stretches in place into an input, and the eye follows down to the cursor.
- **Feel**: expand with `glide`; collapse with `180ms --ease-exit`.
- **How**: shape relay: the search button is the input's outer frame, the magnifier icon stays still on the left, the container expands from a compact width, and the input and clear button on the right fade in `40ms` later and auto `focus()`. A small indicator block or a single search box can use `scaleX` or a controlled width transition in a fixed top bar slot, without pushing neighbouring nav links around.
- **Code**: 

```html
<div class="search-morph" data-open="false">
  <button class="search-trigger" type="button" aria-label="Expand search">⌕</button> <input class="search-field" type="search" placeholder="Search docs and shortcuts"> <button class="search-fold" type="button" aria-label="Collapse search">×</button>
</div>
```

```css
.search-morph { display: inline-flex; align-items: center; height: 38px; padding: 0 6px; border: 1px solid #d4d4d8; border-radius: 10px; background: #fff; overflow: hidden; transform-origin: left center; }
.search-trigger, .search-fold { width: 28px; height: 28px; border: 0; border-radius: 6px; background: none; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.search-trigger:active, .search-fold:active { scale: 0.92; }
.search-field { width: 0; padding: 0; border: 0; outline: 0; font: inherit; opacity: 0; transition: width 180ms var(--ease-exit), opacity 120ms var(--ease-exit), padding 180ms var(--ease-exit); }
.search-fold { opacity: 0; scale: 0.85; pointer-events: none; transition: opacity 120ms var(--ease-exit), scale 120ms var(--ease-exit); }
.search-morph[data-open="true"] .search-field { width: 180px; padding: 0 6px; opacity: 1; transition: width var(--spring-glide-duration) var(--spring-glide), opacity 180ms 40ms var(--ease-out), padding var(--spring-glide-duration) var(--spring-glide); }
.search-morph[data-open="true"] .search-fold { opacity: 1; scale: 1; pointer-events: auto; transition: opacity 180ms 60ms var(--ease-out), scale var(--spring-snap-duration) 60ms var(--spring-snap); }
@media (prefers-reduced-motion: reduce) { .search-field, .search-fold { scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.search-morph').forEach((box) => {
  const input = box.querySelector('.search-field');
  box.querySelector('.search-trigger').addEventListener('click', () => { box.dataset.open = 'true'; input.focus(); });
  box.querySelector('.search-fold').addEventListener('click', () => { box.dataset.open = 'false'; });
});
```

- **Common mistakes**: after clicking the search icon, the icon vanishes suddenly and an input pops up somewhere else; letting the user type only after the `500ms` animation finishes.
- **Reduced motion**: expand directly to the target width and focus the input.
- **Check**: `--action "click:.search-trigger" --action "click:.search-fold"`. In the frames the magnifier stays in place, the outer frame extends smoothly to the right, and the placeholder text appears right after.
