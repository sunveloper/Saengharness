# Media and player motion

Main entry: [patterns.md](patterns.md).

## Contents

- [When to use / when not to](#when-to-use--when-not-to)
- [Player controls](#player-controls)
- [Image viewer](#image-viewer)
- [Video cover to playback](#video-cover-to-playback)

## When to use / when not to

- **When to use**: audio/podcast/video playback bars, zooming in to inspect images in portfolios and social posts, and course or product demo videos switching from cover image to playback in place.
- **When not to**: purely decorative silent background loop videos get no complex player control morphs; single-column long images whose thumbnails already fill the width need no separate dialog viewer; when a list holds a dozen audio bars at once, only the one currently playing gets an active waveform and progress following.

## Player controls

- **Purpose**: feedback and origin. The play triangle and pause bars relay-morph inside the same button; dragging or hovering the progress bar thickens the track slightly, floats the knob out, and snaps it crisply into place on release.
- **Feel**: play/pause icon switch and bar thickening with `snap`; while dragging progress, `transition: none` for zero-lag following.
- **How**: play and pause icons sit in the same `28×28` button; on click the old state shrinks to `0.84`, rotates `12deg` clockwise and fades out, and the new state straightens from `-12deg` and grows to `1` (`--spring-snap`). The progress track is `4px` tall at rest with the knob tucked at `scale: 0.7; opacity: 0`; on press or hover-drag the track rises to `6px`, the knob springs to `scale: 1` with `snap`, the fill advances with `scaleX(var(--p))` (`transform-origin: left center`), and the time readout is locked to `tabular-nums`.
- **Code**:

```html
<div class="media-ctrl" data-playing="false" data-scrub="false" style="--p:0.32">
  <button class="mc-play" type="button" aria-label="Play or pause">
    <span class="mc-ico is-play">▶</span>
    <span class="mc-ico is-pause" aria-hidden="true">❚❚</span>
  </button>
  <div class="mc-bar" role="slider" aria-label="Playback progress" aria-valuenow="32" tabindex="0">
    <div class="mc-track"><span class="mc-fill"></span></div>
    <span class="mc-thumb"></span>
  </div>
  <span class="mc-time">01:18</span>
  <button class="mc-seek" type="button">Drag and snap progress</button>
</div>
```

```css
.media-ctrl { display: flex; align-items: center; gap: 10px; width: 320px; padding: 10px 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; font-variant-numeric: tabular-nums; }
.mc-play { position: relative; display: grid; place-items: center; width: 32px; height: 32px; border: 0; border-radius: 50%; background: #18181b; color: #fff; cursor: pointer; transition: scale 100ms var(--ease-out); }
.mc-play:active { scale: 0.92; }
.mc-ico { grid-area: 1 / 1; font-size: 11px; transition: scale var(--spring-snap-duration) var(--spring-snap), rotate var(--spring-snap-duration) var(--spring-snap), opacity 130ms var(--ease-out); }
.mc-ico.is-pause { opacity: 0; scale: 0.82; rotate: -14deg; }
.media-ctrl[data-playing="true"] .mc-ico.is-play { opacity: 0; scale: 0.82; rotate: 14deg; }
.media-ctrl[data-playing="true"] .mc-ico.is-pause { opacity: 1; scale: 1; rotate: 0deg; }
.mc-bar { position: relative; flex: 1; height: 20px; display: flex; align-items: center; cursor: pointer; }
.mc-track { width: 100%; height: 4px; border-radius: 99px; background: #e4e4e7; overflow: hidden; transition: scale var(--spring-snap-duration) var(--spring-snap); }
.mc-fill { display: block; width: 100%; height: 100%; background: #18181b; transform-origin: left center; scale: var(--p, 0.32) 1; transition: scale var(--spring-snap-duration) var(--spring-snap); }
.mc-thumb { position: absolute; left: calc(var(--p, 0.32) * 100%); width: 12px; height: 12px; margin-left: -6px; border-radius: 50%; background: #18181b; box-shadow: 0 0 0 2px #fff, 0 2px 6px rgba(0,0,0,.25); scale: 0.75; opacity: 0; transition: left var(--spring-snap-duration) var(--spring-snap), scale var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.media-ctrl[data-scrub="true"] .mc-track { scale: 1 1.4; }
.mc-bar:hover .mc-thumb, .media-ctrl[data-scrub="true"] .mc-thumb { scale: 1; opacity: 1; }
.mc-time { font-size: 12px; color: #52525b; }
.mc-seek { padding: 5px 9px; border: 1px solid #d4d4d8; border-radius: 7px; background: #fafafa; font: inherit; font-size: 11px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.mc-seek:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .mc-ico, .mc-track, .mc-fill, .mc-thumb { rotate: 0deg !important; scale: 1 !important; transition: none; } .mc-fill { scale: var(--p, 0.32) 1 !important; } }
```

```js
import { press } from "./motion-kit.js";

document.querySelectorAll('.media-ctrl').forEach((ctrl) => {
  const playBtn = ctrl.querySelector('.mc-play');
  const time = ctrl.querySelector('.mc-time');
  press(playBtn, { scale: 0.92 });
  playBtn.addEventListener('click', () => {
    ctrl.dataset.playing = ctrl.dataset.playing !== 'true';
  });
  ctrl.querySelector('.mc-seek').addEventListener('click', () => {
    const next = ctrl.dataset.scrub !== 'true';
    ctrl.dataset.scrub = next;
    ctrl.style.setProperty('--p', next ? '0.68' : '0.32');
    time.textContent = next ? '02:46' : '01:18';
  });
});
```

- **Common mistakes**: a `300ms ease` transition still on while dragging the bar, so the knob trails far behind the finger; the button frame changing size when switching play and pause.
- **Reduced motion**: play/pause icon and progress position switch directly, no rotation morph or knob scale.
- **Check**: `--action "click:.mc-play" --action "click:.mc-seek"`. In the frames the play icon relays smoothly into two bars, and on the progress snap the track thickens, the knob floats out and lands crisply.

## Image viewer

- **Purpose**: origin and feedback. A double tap zooms in to inspect with that point as the focus; when dragging down to close, the background mask fades in sync with the drag distance, and on release the image shrinks back along its path into its thumbnail slot instead of fading out in place.
- **Feel**: focus zoom on double tap and shrinking back on release both use `glide`; during the follow-the-finger pull, write the offset directly with no transition.
- **How**: on double tap set `transform-origin` to the tapped point, then zoom to `1.65x`, so that point stays pinned. Swipe-down-to-close is handed to `drag()`: the image moves down with the finger while shrinking by `1 - Math.min(0.35, dy / 420)`, and the mask opacity fades by `1 - dy / 260` in sync; on release, if the velocity-projected landing point is beyond `64px` (a short drag with a downward flick counts), close it, using `flip()` to shrink the large image from its current position back into the original thumbnail slot in the list; otherwise spring back. No swipe-down close while zoomed in. Two buttons are the equivalent entries for double tap and swipe down.
- **Code**:

```html
<div class="img-viewer" data-mode="open">
  <div class="iv-stage">
    <div class="iv-thumb-row">
      <span class="iv-origin-thumb"></span>
      <span class="iv-origin-meta">Thumbnail in place · poolside notes</span>
    </div>
    <div class="iv-overlay">
      <div class="iv-photo"><span>Double-tap to zoom · swipe down to close</span></div>
    </div>
  </div>
  <div class="iv-actions">
    <button class="iv-zoom-btn" type="button">Zoom / restore</button>
    <button class="iv-dismiss-btn" type="button">Close / open</button>
  </div>
</div>
```

```css
.img-viewer { width: 310px; }
.iv-stage { position: relative; height: 158px; margin-bottom: 10px; border: 1px solid #e4e4e7; border-radius: 12px; background: #faf8f1; overflow: hidden; }
.iv-thumb-row { display: flex; align-items: center; gap: 10px; padding: 14px; }
.iv-origin-thumb { width: 88px; height: 62px; border-radius: 8px; background: linear-gradient(135deg, #3e5a4b, #1f2a24); flex-shrink: 0; }
.iv-origin-meta { font-size: 12.5px; color: #52525b; }
.iv-overlay { position: absolute; inset: 0; background: rgba(24,24,27, calc(.82 * var(--dim, 1))); display: grid; place-items: center; transition: background-color 240ms var(--ease-out); }
.iv-photo { width: 168px; height: 112px; border-radius: 10px; background: radial-gradient(circle at 68% 36%, #c8a97e 0%, #3e5a4b 52%, #1f2a24 100%); color: #faf8f1; font-size: 12px; display: grid; place-items: center; transform-origin: 68% 36%; scale: 1; cursor: grab; user-select: none; touch-action: none; transition: scale var(--spring-glide-duration) var(--spring-glide); }
.img-viewer.is-live .iv-overlay, .img-viewer.is-live .iv-photo { transition: none; } /* finger on screen: mask and size follow directly */
.img-viewer[data-mode="zoom"] .iv-photo { scale: 1.65; cursor: zoom-out; pointer-events: none; }
.img-viewer[data-mode="closed"] .iv-overlay { background: rgba(24,24,27,0); pointer-events: none; }
.img-viewer[data-mode="closed"] .iv-photo { position: absolute; left: 14px; top: 14px; width: 88px; height: 62px; border-radius: 8px; color: transparent; }
.iv-actions { display: flex; gap: 8px; }
.iv-actions button { padding: 7px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.iv-actions button:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .iv-photo, .iv-overlay { transition: none; } }
```

```js
import { drag, flip, measure } from "./motion-kit.js";

document.querySelectorAll('.img-viewer').forEach((box) => {
  const photo = box.querySelector('.iv-photo');
  const overlay = box.querySelector('.iv-overlay');
  const DISMISS = 64;
  let closing = false;
  // Switching state changes the image's position and size: measure the current look first, then transition from there after switching
  const setMode = (mode) => {
    const first = measure(photo);
    photo.style.translate = photo.style.scale = '';
    box.style.removeProperty('--dim');
    box.dataset.mode = mode;
    flip(photo, first, { feel: 'glide' });
  };
  drag(photo, {
    axis: 'y', min: 0, max: 140,
    onMove: (dy) => {
      const d = Math.max(0, dy);
      photo.style.scale = String(1 - Math.min(0.35, d / 420));
      box.style.setProperty('--dim', String(Math.max(0, 1 - d / 260)));
    },
    onRelease: ({ pos, projected }) => {
      closing = projected > DISMISS;
      return closing ? pos : 0; // when closing, stay in place and let the shrink back to the thumbnail below take over; otherwise spring back
    },
    onSettle: () => {
      box.classList.remove('is-live');
      if (closing) { closing = false; setMode('closed'); }
    },
  });
  photo.addEventListener('pointerdown', () => box.classList.add('is-live'));
  overlay.addEventListener('dblclick', (e) => {
    if (box.dataset.mode === 'closed') return;
    if (box.dataset.mode === 'open') {
      const r = photo.getBoundingClientRect();
      photo.style.transformOrigin = `${e.clientX - r.left}px ${e.clientY - r.top}px`; // wherever the double tap lands stays still
    }
    box.dataset.mode = box.dataset.mode === 'zoom' ? 'open' : 'zoom';
  });
  box.querySelector('.iv-zoom-btn').addEventListener('click', () => {
    if (box.dataset.mode === 'closed') { setMode('open'); return; }
    box.dataset.mode = box.dataset.mode === 'zoom' ? 'open' : 'zoom';
  });
  box.querySelector('.iv-dismiss-btn').addEventListener('click', () => setMode(box.dataset.mode === 'closed' ? 'open' : 'closed'));
});
```

- **Common mistakes**: double tap always zooms rigidly toward the picture center wherever you tap; on close the black mask vanishes suddenly in the last millisecond and the large image fades out mid-screen, with no sign of which thumbnail it returned to; swipe-down close looks only at drag distance, so a downward flick springs back; only a button can close it, the finger cannot drag.
- **Reduced motion**: the follow-the-finger pull stays; zoom level and close/return switch directly, no scaling or flight path.
- **Check**: `--action "click:.iv-zoom-btn" --action "click:.iv-zoom-btn" --action "click:.iv-dismiss-btn"`. In the frames the image zooms in smoothly around the top-right focus and restores; on close the mask fades and the image shrinks toward the original thumbnail on the left. Confirm by hand: double-tap the bottom-left corner of the image and that corner stays still; dragging down fades the mask along, a light flick closes it, and a short slow drag released springs back.

## Video cover to playback

- **Purpose**: origin. When the play button on a video cover is clicked, the cover container itself expands into the player stage, the play button dissolves along the way and the control bar rises from the bottom edge, with no new window and no black flash.
- **Feel**: cover container expanding into the player with `glide`; the top title and bottom control bar surface `60ms` later with `enter` (`out`).
- **How**: list and playback states share one stage, or use `flip(player, cover, { feel: 'glide' })` to interpolate from the cover's measured rect to the player rect. On click the central round play button grows `1.08×` and fades out, the container frame opens from a compact cover to a `16:9` playback frame, and the bottom progress bar slides in from `8px` below `60ms` later. When folding, the control bar hides first and the player shrinks back to the cover position.
- **Code**:

```html
<div class="vid-expand" data-playing="false">
  <div class="ve-stage">
    <button class="ve-cover" type="button">
      <span class="ve-play-pill">▶ Play sample · 01:42</span>
    </button>
    <div class="ve-player" hidden>
      <div class="ve-canvas"><strong>Now playing · glaze macro footage</strong></div>
      <div class="ve-bar">
        <span>❚❚ 00:14 / 01:42</span>
        <button class="ve-fold" type="button">Fold back to cover</button>
      </div>
    </div>
  </div>
</div>
```

```css
.vid-expand { width: 310px; }
.ve-stage { position: relative; height: 162px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; overflow: hidden; }
.ve-cover { display: flex; align-items: flex-end; width: 176px; height: 104px; padding: 10px 12px; border: 0; border-radius: 10px; background: linear-gradient(135deg, #3e5a4b, #18221e); color: #faf8f1; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), box-shadow 180ms var(--ease-out); }
.ve-cover:hover { box-shadow: 0 10px 22px -10px rgba(24,34,30,.45); }
.ve-cover:active { scale: 0.97; }
.ve-play-pill { padding: 4px 10px; border-radius: 999px; background: rgba(250,248,241,.92); color: #1f2a24; font-size: 11.5px; font-weight: 600; }
.ve-player { position: absolute; inset: 8px; border-radius: 11px; background: #141c18; color: #faf8f1; overflow: hidden; display: flex; flex-direction: column; justify-content: space-between; }
.ve-player[hidden] { display: none; }
.ve-canvas { flex: 1; display: grid; place-items: center; font-size: 13px; background: radial-gradient(circle at 50% 40%, #3e5a4b 0%, #141c18 75%); }
.ve-bar { display: flex; align-items: center; justify-content: space-between; padding: 8px 12px; background: rgba(0,0,0,.38); font-size: 11.5px; font-variant-numeric: tabular-nums; }
.ve-fold { padding: 4px 9px; border: 0; border-radius: 6px; background: rgba(255,255,255,.16); color: #fff; font: inherit; font-size: 11px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ve-fold:active { scale: 0.95; }
```

```js
import { enter, flip } from "./motion-kit.js";

document.querySelectorAll('.vid-expand').forEach((box) => {
  const cover = box.querySelector('.ve-cover');
  const player = box.querySelector('.ve-player');
  const bar = box.querySelector('.ve-bar');

  cover.addEventListener('click', () => {
    box.dataset.playing = 'true';
    player.hidden = false;
    flip(player, cover, { feel: 'glide' });
    enter(bar, { from: 'up', distance: 8, feel: 'out', delay: 60 });
  });

  box.querySelector('.ve-fold').addEventListener('click', () => {
    box.dataset.playing = 'false';
    flip(cover, player, { feel: 'glide' });
    player.hidden = true;
  });
});
```

- **Common mistakes**: clicking the cover leaves it in place while a black video box bursts out of `scale(0)` in the screen center; the page flashes white for a frame before the video starts.
- **Reduced motion**: cover and player switch directly in place, no frame-opening morph.
- **Check**: `--action "click:.ve-cover" --action "click:.ve-fold"`. In the frames the compact cover expands continuously from its position into a wide player with the bottom control bar surfacing right after, and on fold it shrinks back to the cover size along the same path.
