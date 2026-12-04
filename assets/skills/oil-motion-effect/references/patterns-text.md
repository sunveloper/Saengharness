# Text and typography motion

Main entry: [patterns.md](patterns.md). Text motion is the easiest to abuse into noise; read "When not to use" on each card before you start.

## Contents

- [Headline word-by-word reveal](#headline-word-by-word-reveal)
- [Character scramble swap](#character-scramble-swap)
- [Seamless marquee](#seamless-marquee)
- [Number count](#number-count)
- [Gradient sheen sweeps once](#gradient-sheen-sweeps-once)
- [Keyword rotation](#keyword-rotation)

## Headline word-by-word reveal

- **Purpose**: guidance. Lift the hero headline in by semantic phrase, leading the eye through the first sentence.
- **Feel**: each word `--ease-out` `360ms`, `45ms` stagger between words, whole sentence within `600ms`.
- **How**: split by phrase (Chinese: 2–4 character semantic chunks; English: by word) into `<span class="word-unit">`, rising from `opacity: 0; translate: 0 8px; filter: blur(3px)` to place. **When not to use**: never split into word reveals for long body text, docs, chat replies, list item titles or anything users must scan fast; at most one headline per screen.
- **Code**: 

```html
<div class="word-reveal">
  <h2 class="wr-title" aria-label="Make every press echo with real physics">
    <span class="wr-w">Make every press</span>
    <span class="wr-w">echo with real</span>
    <span class="wr-w">physics</span>
  </h2>
  <button class="wr-btn" type="button">Replay word reveal</button>
</div>
```

```css
.word-reveal { width: 300px; }
.wr-title { margin: 0 0 12px; font-size: 18px; line-height: 1.4; display: flex; flex-wrap: wrap; gap: 4px; }
.wr-w { display: inline-block; }
.wr-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.wr-btn:active { scale: 0.97; }
```

```js
import { stagger } from "./motion-kit.js";

document.querySelectorAll('.word-reveal').forEach((box) => {
  const words = box.querySelectorAll('.wr-w');
  const run = () => stagger(words, { gap: 45, distance: 8, feel: 'out' });
  run();
  box.querySelector('.wr-btn').addEventListener('click', run);
});
```

- **Common mistakes**: splitting a few hundred characters of body text into hundreds of per-character `<span>`s so the first screen is still playing after 3 seconds; displacement above `30px` that looks like scrolling lyrics.
- **Reduced motion**: show all phrases sharp at once, no displacement or blur transition.
- **Check**: `--action "click:.wr-btn"`. In the frames the three semantic chunks lift and settle softly left to right within `480ms`.

## Character scramble swap

- **Purpose**: brand and feedback. Imitate terminal decoding or a flip board, converging fast from a short set of monospace candidate characters to the target word.
- **Feel**: total `360–480ms`, locking position by position from left to right.
- **How**: lock the character width with `font-variant-numeric: tabular-nums` or a monospace font; for the first `60%` of the time swap characters randomly while locking real target characters from left to right. **When not to use**: never for non-technical, non-lab brands (humanities reading, baby care, medical, government, financial bills); never for error messages, form validation, prices or balances, users must not wonder whether a number was miscalculated.
- **Code**: 

```html
<div class="scramble-box">
  <div class="sc-readout" data-target="SPRING · 229MS">SPRING · 229MS</div>
  <button class="sc-btn" type="button">Trigger decode scramble</button>
</div>
```

```css
.scramble-box { width: 280px; }
.sc-readout { margin-bottom: 10px; padding: 10px 12px; border: 1px solid #e4e4e7; border-radius: 9px; background: #18181b; color: #e4e4e7; font: 600 14px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace; letter-spacing: 0.04em; }
.sc-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sc-btn:active { scale: 0.97; }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.scramble-box').forEach((box) => {
  const el = box.querySelector('.sc-readout');
  const pool = '0123456789ABCDEF×+·';
  const targets = ['SPRING · 229MS', 'STIFF · 503.6', 'BOUNCE · 0.12'];
  let idx = 0;
  box.querySelector('.sc-btn').addEventListener('click', () => {
    idx = (idx + 1) % targets.length;
    const target = targets[idx];
    if (reduced()) { el.textContent = target; return; }
    const total = 420;
    let start; // take the start from the first frame's own timestamp, do not mix with performance.now()
    const tick = (now) => {
      start ??= now;
      const p = Math.min(1, (now - start) / total);
      const locked = Math.floor(p * target.length);
      let out = '';
      for (let i = 0; i < target.length; i++) {
        out += (i < locked || target[i] === ' ') ? target[i] : pool[(i + Math.floor(now / 35)) % pool.length];
      }
      el.textContent = out;
      if (p < 1) requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });
});
```

- **Common mistakes**: running scramble on a proportional font so the whole line width jitters every frame; scrambling for 2 seconds without settling.
- **Reduced motion**: replace with the new copy directly, skip the intermediate random characters.
- **Check**: `--action "click:.sc-btn"`, or add `--timeline 2000` to record a real-time timeline sheet. In the frames characters lock left to right, the outer frame width does not move, fully settled by about `420ms`.

## Seamless marquee

- **Purpose**: guidance. Show a continuous stream of partner logos or inspiration tiles; on hover to look at details it decelerates smoothly to a slow cruise instead of slamming to a stop.
- **Feel**: constant speed normally; on hover the speed multiplier eases down to `0.25` by exponential damping within `280ms`, and back to `1` smoothly after leaving.
- **How**: duplicate the content into two identical tracks and wrap seamlessly when the offset reaches one track width `halfWidth` (`x %= halfWidth`); interpolate the current speed with `requestAnimationFrame` (or Web Animations `playbackRate`) as `v += (targetV - v) * 0.12`. **When not to use**: never use a marquee for warnings, instructions users must finish reading, back-office workbenches or form pages; never two or more simultaneously scrolling marquees on one page.
- **Code**: 

```html
<div class="marquee-box" data-active="true">
  <div class="mq-viewport">
    <div class="mq-track">
      <span class="mq-pill">SwiftUI Spring</span>
      <span class="mq-pill">Compose Physics</span>
      <span class="mq-pill">CSS linear()</span>
      <span class="mq-pill">Motion Layout</span>
      <span class="mq-pill" aria-hidden="true">SwiftUI Spring</span>
      <span class="mq-pill" aria-hidden="true">Compose Physics</span>
      <span class="mq-pill" aria-hidden="true">CSS linear()</span>
      <span class="mq-pill" aria-hidden="true">Motion Layout</span>
    </div>
  </div>
  <button class="mq-slow-btn" type="button">Toggle hover slowdown (0.25×)</button>
</div>
```

```css
.marquee-box { width: 280px; }
.mq-viewport { overflow: hidden; margin-bottom: 10px; padding: 10px 0; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; mask-image: linear-gradient(90deg, transparent, #000 12%, #000 88%, transparent); }
.mq-track { display: flex; gap: 8px; width: max-content; will-change: transform; }
.mq-pill { padding: 5px 11px; border-radius: 999px; background: #f4f4f5; font-size: 12px; color: #18181b; white-space: nowrap; }
.mq-slow-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.mq-slow-btn:active { scale: 0.97; }
```

```js
import { lerp, reduced } from "./motion-kit.js";

document.querySelectorAll('.marquee-box').forEach((box) => {
  const track = box.querySelector('.mq-track');
  let x = 0, speed = 0.55, targetSpeed = 0.55;
  const step = () => {
    if (reduced()) return;
    speed = lerp(speed, targetSpeed, 0.12);
    x -= speed;
    const half = track.scrollWidth / 2;
    if (half > 0 && -x >= half) x += half;
    track.style.transform = `translate3d(${x.toFixed(2)}px, 0, 0)`;
    requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
  box.querySelector('.mq-viewport').addEventListener('mouseenter', () => { targetSpeed = 0.14; });
  box.querySelector('.mq-viewport').addEventListener('mouseleave', () => { targetSpeed = 0.55; });
  box.querySelector('.mq-slow-btn').addEventListener('click', () => {
    targetSpeed = targetSpeed < 0.3 ? 0.55 : 0.14;
  });
});
```

- **Common mistakes**: changing `animation-duration` on hover so the track jumps back to the start; `animation-play-state: paused` that brakes dead; head and tail not aligned to `halfWidth`, so it flashes once per loop.
- **Reduced motion**: stop the auto scroll and allow static horizontal browsing.
- **Check**: `--action "click:.mq-slow-btn"`, plus `--timeline 2000` for a real-time timeline sheet. In the sheet the capsule stream moves left continuously with no jump back to the start; after slowing, the per-frame step is clearly shorter and still smooth.

## Number count

- **Purpose**: feedback and origin. When an amount, metric or like count updates, show the direction and size of the change.
- **Feel**: small steps (+1 / -1) use a single-column vertical roll with `snap`; large jumps interpolate over `480ms` with cubic ease-out (`1 - (1 - t)^3`).
- **How**: keep `font-variant-numeric: tabular-nums` throughout so thousands separators and decimal points do not jitter sideways; do not run up from `0` slowly, start from the old value (or `82%` of the target) and finish cleanly within `480ms`. **When not to use**: never count up non-metric identifiers such as page numbers, version numbers, years, phone numbers or order numbers; for tables refreshing many times per second only flash the background of the changed cell, no continuous digit rolling.
- **Code**: 

```html
<div class="count-card">
  <div class="cc-num" data-val="1280">1,280</div>
  <button class="cc-btn" type="button">Update metric (+360)</button>
</div>
```

```css
.count-card { width: 280px; }
.cc-num { margin-bottom: 10px; font-size: 26px; font-weight: 700; font-variant-numeric: tabular-nums; letter-spacing: -0.02em; color: #18181b; }
.cc-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.cc-btn:active { scale: 0.97; }
```

```js
import { lerp, reduced } from "./motion-kit.js";

document.querySelectorAll('.count-card').forEach((card) => {
  const numEl = card.querySelector('.cc-num');
  let current = 1280;
  card.querySelector('.cc-btn').addEventListener('click', () => {
    const from = current;
    const to = current + 360;
    current = to;
    if (reduced()) {
      numEl.textContent = to.toLocaleString('en-US');
      return;
    }
    const dur = 480;
    let t0; // take the start from the first frame's own timestamp, do not mix with performance.now()
    const out = (t) => 1 - Math.pow(1 - t, 3);
    const frame = (now) => {
      t0 ??= now;
      const p = Math.min(1, (now - t0) / dur);
      const val = Math.round(lerp(from, to, out(p)));
      numEl.textContent = val.toLocaleString('en-US');
      if (p < 1) requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  });
});
```

- **Common mistakes**: no `tabular-nums`, so the unit after the number twitches sideways while it rolls; rolling every card from `0` to `99,800` over 2 seconds on every page open.
- **Reduced motion**: show the updated final value directly.
- **Check**: `--action "click:.cc-btn"`, or add `--timeline 2000` to record a real-time timeline sheet. The number counts up fast then slow into place within `480ms`, digits aligned without wobble.

## Gradient sheen sweeps once

- **Purpose**: brand and feedback. At the moment a state is reached, a badge unlocks or the hero phrase lands, let one highlight sweep across the glyphs left to right once, then return to solid color.
- **Feel**: one sheen sweep `650ms cubic-bezier(0.22, 1, 0.36, 1)`, played `1` time only.
- **How**: use `background-clip: text; -webkit-background-clip: text; color: transparent` with a `linear-gradient(110deg, #18181b 38%, #71717a 46%, #d4af37 50%, #71717a 54%, #18181b 62%)` holding a narrow bright band and `background-size: 240% 100%`; on trigger push `background-position-x` from `120%` to `-20%` once and stop. **When not to use**: never attach `infinite` and let it blink like neon; never use shimmer text for body paragraphs, form labels, secondary buttons or error messages; at most one short word or badge per screen.
- **Code**: 

```html
<div class="shimmer-text" data-shine="false">
  <div class="st-phrase">Oil Motion · physical feel ready</div>
  <button class="st-btn" type="button">Single sheen sweep</button>
</div>
```

```css
.shimmer-text { width: 280px; }
.st-phrase { margin-bottom: 10px; font-size: 17px; font-weight: 700; background-image: linear-gradient(110deg, #18181b 36%, #92702a 47%, #e5c158 50%, #92702a 53%, #18181b 64%); background-size: 240% 100%; background-position: 120% 0; -webkit-background-clip: text; background-clip: text; color: transparent; }
.shimmer-text[data-shine="true"] .st-phrase { background-position: -20% 0; transition: background-position 600ms cubic-bezier(0.22, 1, 0.36, 1); }
.st-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.st-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .st-phrase, .shimmer-text[data-shine="true"] .st-phrase { background-image: none; color: #18181b; transition: none; } }
```

```js
document.querySelectorAll('.shimmer-text').forEach((box) => {
  box.querySelector('.st-btn').addEventListener('click', () => {
    box.dataset.shine = 'false';
    void box.offsetWidth;
    box.dataset.shine = 'true';
  });
});
```

- **Common mistakes**: writing `animation: text-shimmer 2s linear infinite` so the page title flashes endlessly like a street sign; a bright band with too little contrast that eats the glyph strokes.
- **Reduced motion**: drop the gradient clip and show steady solid-color text.
- **Check**: `--action "click:.st-btn"`. In the frames one warm gold highlight sweeps along the glyphs left to right once, then the text returns to a calm dark color with no looping animation.

## Keyword rotation

- **Purpose**: guidance and brand. In a fixed first-screen sentence pattern, flip only one core word slot through a vertical mask slot, with the outer width easing to wrap the new word and the prefix and suffix not moving.
- **When to use / when not to**: for product positioning sentences (such as "Built for [designers / enginee
- **Feel and exact values**: the old word slides up `translate: 0 -100%; opacity: 0` (`140ms --ease-exit`), the new word rises from below `translate: 0 70%; opacity: 0` into place (`snap` or `240ms --ease-out`), and the slot width adapts in sync with `measure()` + `flip()` (or a `width` transition at `snap`).
- **How**: the slot `.rot-slot` gets `overflow: hidden; display: inline-flex`, and the outer heading gets a full `aria-label` so screen readers are not interrupted repeatedly while words change.
- **Code**: 

```html
<div class="rot-box">
  <h3 class="rot-heading" aria-label="Polish every modal transition, micro-interaction and scroll narrative with physical feel">
    <span>Polish every</span>
    <span class="rot-slot"><strong class="rot-word">modal transition</strong></span>
  </h3>
  <button class="rot-next" type="button">Next keyword</button>
</div>
```

```css
.rot-box { width: 280px; }
.rot-heading { margin: 0 0 10px; font-size: 16px; font-weight: 600; color: #18181b; display: flex; align-items: center; gap: 6px; }
.rot-slot { display: inline-flex; padding: 2px 10px; border-radius: 7px; background: #22302a; color: #faf8f1; overflow: hidden; }
.rot-word { display: inline-block; white-space: nowrap; }
.rot-next { padding: 6px 12px; border: 0; border-radius: 7px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.rot-next:active { scale: 0.96; }
```

```js
import { enter, measure, flip } from "./motion-kit.js";

document.querySelectorAll('.rot-box').forEach((box) => {
  const slot = box.querySelector('.rot-slot');
  const word = box.querySelector('.rot-word');
  const list = ['modal transition', 'press feedback', 'one take'];
  let idx = 0;
  box.querySelector('.rot-next').addEventListener('click', () => {
    const first = measure(slot);
    idx = (idx + 1) % list.length;
    word.textContent = list[idx];
    flip(slot, first, { feel: 'snap' });
    enter(word, { from: 'up', distance: 12, feel: 'snap' });
  });
});
```

- **Common mistakes**: the slot does not adapt smoothly to the new word width, so the full stop on the right jumps stiffly with every word of different length; fading the whole sentence out and in.
- **Reduced motion**: `flip()` and `enter()` strip vertical displacement and scale automatically, replacing the word directly.
- **Check**: `--action "click:.rot-next"`. In the frames the dark green slot stretches smoothly with the word length, the new word rises from the lower edge and settles, and the left prefix stays rock still.
