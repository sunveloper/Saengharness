# Highlight moments

Main entry: [patterns.md](patterns.md).

## Contents

- [When to use](#when-to-use)
- [Red overflow bleed (like)](#red-overflow-bleed-like)
- [Water ripple (pop)](#water-ripple-pop)
- [Liquid fill](#liquid-fill)
- [Squash and stretch](#squash-and-stretch)
- [Jelly settle](#jelly-settle)
- [Paper plane flies off](#paper-plane-flies-off)
- [Swallow (shopping bag)](#swallow-shopping-bag)
- [Sun turns into moon](#sun-turns-into-moon)
- [Sheen sweep](#sheen-sweep)
- [Star twinkle](#star-twinkle)

## When to use

A highlight moment is not general feedback; it is the one piece of polish that makes users feel a small stir after finishing an action and want to tap it again. Check four boundaries before starting:

- **Keep only one or two per page**: the vast majority of controls on a page should stay quiet; pick just one or two to give a concrete physical texture (water surface, liquid, soft rubber, folded paper, starburst). Bouncing everywhere and scattering particles everywhere turns the highlight into noise.
- **Place it on the emotional peak**: keep it for the moment users express love, fulfil a wish or confirm a delivery: double-tapping to like a work, sending a message, putting a chosen object into the shopping bag, finishing an upload or check-in; never add highlights to high-frequency tab switching, paging or menu opening.
- **Do not block the next action**: business state takes effect at the instant of the click, and the highlight layers all get `pointer-events: none` and play out by themselves beside or behind, so users can keep scrolling or click other buttons at any time.
- **At most 1.2 seconds**: the main shape change finishes within `400–650ms`, and the afterglow (such as halo dissipating, starburst fading) clears within `1.2s`; the main energy of the first half of the water-refraction aftermath is also spent within `1s`, ending fully still, with no infinitely looping tail left behind.

## Red overflow bleed (like)

- **Purpose**: brand and feedback. Physical sensation: when double-tapping the picture, the big heart is like a drop of red paint landing on a canvas, first flattening and swelling, pausing to gather force and puffing out to its limit before being popped; the red ripples outward along the heart outline in two rings thick to thin, while 7 small droplets, stretched first and then rounding and falling, are flung out along the normals, and a soft warm color spreads under the photo and slowly fades; the small heart liquid in the action bar below fills up with a light bounce, and the number rolls up in step. Suitable scenes: double-tap like in photography, illustration, journaling and content communities.
- **Feel**: the big heart swelling, filling and popping takes `640ms` (swell `cubic-bezier(.3, .7, .3, 1)`, gather `cubic-bezier(.5, 0, .75, 0)`, fill and pop `cubic-bezier(.3, 0, .2, 1)`); the two heart ripples spread at `420ms` (the instant of the pop), lasting `760ms` and `940ms`, with `cubic-bezier(.2, .75, .3, 1)`; the droplets fly out in `720ms`; the warm glow spreads in `1100ms`; the bottom small heart liquid rises in `380ms cubic-bezier(.3, .7, .2, 1)`, and the number roll uses `snap`.
- **How**: 
  1. **A three-beat rhythm of swell, fill and pop**: the big heart `.pop` springs from `scale(0.2)` flattened to `scale(1.12, 0.96)` (`offset: 0.26`), retracts to `scale(0.96, 1.04)` (`offset: 0.4`) and `scale(1)` (`offset: 0.5`), then at `offset: 0.66` swells outward to `scale(1.16)` and quickly shrinks to `scale(0.6); opacity: 0` as it is popped.
  2. **Two ripples spread along the heart outline**: two hollow stroked rings `.ring` sharing the same `<path>` as the main heart start `120ms` apart at `420ms` (the instant the heart is popped), spreading from `scale(1)`, `stroke-width: 7 / 4.5` to `scale(1.6 / 1.95)`, `stroke-width: 0.5; opacity: 0`, thinner and fainter the further out.
  3. **Fling out stretched droplets and a warm glow**: 7 `<circle class="drop">` lift off hugging the heart edge; in the first part of the flight they stretch along the direction of motion (`scale(1.5r, 0.75r)`), in the middle round up (`scale(r)`), and at the end fall `8px` with gravity, shrinking and vanishing; the bottom radial gradient `.glow` spreads in sync and then fades. Do not use an SVG gooey filter (`feGaussianBlur` + `feColorMatrix` squeezes the heart into an irregular blob).
- **Code**: 

```html
<div class="post" id="scene-like" data-liked="false">
    <div class="post-head"><i></i>Pondside sketch</div>
  <div class="post-photo">
    <div class="splash" aria-hidden="true">
      <span class="glow"></span>
      <svg viewBox="0 0 260 260">
        <g transform="translate(15,-30)">
          <path class="ring r1" d="M130 214 124 208.8C102.8 189.6 88.8 177.2 88.8 160.4 88.8 146.8 99.4 136.2 113 136.2c7.8 0 15.2 3.6 17 9.4 1.8-5.8 9.2-9.4 17-9.4 13.6 0 24.2 10.6 24.2 24.2 0 16.8-14 29.2-35.2 48.4L130 214Z"/>
          <path class="ring r2" d="M130 214 124 208.8C102.8 189.6 88.8 177.2 88.8 160.4 88.8 146.8 99.4 136.2 113 136.2c7.8 0 15.2 3.6 17 9.4 1.8-5.8 9.2-9.4 17-9.4 13.6 0 24.2 10.6 24.2 24.2 0 16.8-14 29.2-35.2 48.4L130 214Z"/>
          <g class="pop"><path class="heart" d="M130 214 124 208.8C102.8 189.6 88.8 177.2 88.8 160.4 88.8 146.8 99.4 136.2 113 136.2c7.8 0 15.2 3.6 17 9.4 1.8-5.8 9.2-9.4 17-9.4 13.6 0 24.2 10.6 24.2 24.2 0 16.8-14 29.2-35.2 48.4L130 214Z"/></g>
          <g class="drops"></g>
        </g>
      </svg>
    </div>
  </div>
  <div class="post-bar">
    <span class="like" aria-hidden="true">
      <svg viewBox="-10 -10 44 42">
        <defs><clipPath id="hc"><path d="M12 21.2 10.5 19.9C5.2 15.1 1.7 12 1.7 8.1 1.7 5 4.1 2.6 7.2 2.6c1.8 0 3.5.8 4.8 2.2 1.3-1.4 3-2.2 4.8-2.2 3.1 0 5.5 2.4 5.5 5.5 0 3.9-3.5 7-8.8 11.8L12 21.2Z"/></clipPath></defs>
        <g clip-path="url(#hc)"><rect class="level" x="0" y="0" width="24" height="24" fill="#d0625a"/></g>
        <path class="outline" d="M12 21.2 10.5 19.9C5.2 15.1 1.7 12 1.7 8.1 1.7 5 4.1 2.6 7.2 2.6c1.8 0 3.5.8 4.8 2.2 1.3-1.4 3-2.2 4.8-2.2 3.1 0 5.5 2.4 5.5 5.5 0 3.9-3.5 7-8.8 11.8L12 21.2Z"/>
      </svg>
    </span>
    <span class="count"><span>1,20</span><span class="roll"><b class="from">3</b><b class="to">4</b></span></span>
    <span style="color:#8a918b">likes</span>
    <button class="like-trigger" type="button">Double-tap to like</button>
  </div>
</div>
```

```css
.post { position: relative; width: 320px; border-radius: 16px; overflow: hidden; background: #fff; border: 1px solid #e4e4e7; }
.post-head { display: flex; align-items: center; gap: 8px; padding: 10px 14px; font-size: 13px; font-weight: 600; }
.post-head i { width: 24px; height: 24px; border-radius: 50%; background: linear-gradient(135deg, #5f7f6c, #22302a); }
.post-photo { position: relative; height: 190px; overflow: hidden; background: linear-gradient(145deg, #3e5a4b 0%, #22302a 58%, #c8a97e 100%); }
.post-bar { display: flex; align-items: center; gap: 8px; padding: 10px 14px 12px; font-size: 13px; }
.splash { position: absolute; left: 160px; top: 95px; width: 300px; height: 300px; margin: -150px 0 0 -150px; pointer-events: none; }
.splash svg { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
.splash .heart { fill: #d65f55; filter: drop-shadow(0 6px 14px rgba(120,24,18,.35)); }
.splash .ring { fill: none; stroke: #d65f55; opacity: 0; }
.splash .pop, .splash .drop { opacity: 0; }
.splash .drop { fill: #d65f55; }
.splash .glow { position: absolute; inset: 22%; border-radius: 50%; background: radial-gradient(circle, rgba(236,120,104,.45), rgba(236,120,104,0) 65%); opacity: 0; }
.splash svg * { transform-box: fill-box; transform-origin: center; }
.like { position: relative; width: 24px; height: 22px; }
.like svg { position: absolute; left: -10px; top: -10px; width: 44px; height: 42px; overflow: visible; }
.like .outline { fill: none; stroke: #1f2a24; stroke-width: 1.6; transition: stroke 160ms var(--ease-out) 260ms; }
.like .level { transform: translateY(22px); transition: transform 380ms cubic-bezier(.3,.7,.2,1); }
.post[data-liked="true"] .like .level { transform: translateY(0); }
.post[data-liked="true"] .like .outline { stroke: #d0625a; }
.count { position: relative; display: inline-flex; height: 18px; overflow: hidden; font-variant-numeric: tabular-nums; font-weight: 600; }
.count .roll { position: relative; display: inline-block; width: .62em; }
.count .roll b { position: absolute; left: 0; top: 0; font-weight: 600; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.count .roll .to { translate: 0 100%; opacity: 0; }
.post[data-liked="true"] .count .from { translate: 0 -100%; opacity: 0; }
.post[data-liked="true"] .count .to { translate: 0 0; opacity: 1; }
.like-trigger { margin-left: auto; padding: 6px 12px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.like-trigger:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .like .level, .count .roll b { transition: none; } }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.post').forEach((root) => {
  const splash = root.querySelector('.splash');
  const pop = splash.querySelector('.pop');
  const rings = [...splash.querySelectorAll('.ring')];
  const glow = splash.querySelector('.glow');
  const dropsG = splash.querySelector('.drops');
  const SVG = 'http://www.w3.org/2000/svg';
  const DROPS = [[100, 150, -150, 38, 4.2], [96, 182, 175, 34, 3.4], [112, 204, 135, 30, 3], [148, 204, 45, 30, 3], [164, 182, 5, 34, 3.4], [160, 150, -30, 38, 4.2], [130, 146, -90, 30, 3.2]];
  const drops = DROPS.map(([x, y]) => {
    const c = document.createElementNS(SVG, 'circle');
    c.setAttribute('class', 'drop'); c.setAttribute('cx', x); c.setAttribute('cy', y); c.setAttribute('r', '1');
    dropsG.appendChild(c); return c;
  });
  const SOFT = 'cubic-bezier(.2,.75,.3,1)';

  function trigger(x = 160, y = 95) {
    root.dataset.liked = 'false';
    void root.offsetWidth;
    root.dataset.liked = 'true';
    if (reduced()) return;
    splash.style.left = `${x}px`; splash.style.top = `${y}px`;
    pop.animate([
      { transform: 'scale(.2)', opacity: 0 },
      { transform: 'scale(1.12, .96)', opacity: 1, offset: .26, easing: 'cubic-bezier(.3,.7,.3,1)' },
      { transform: 'scale(.96, 1.04)', opacity: 1, offset: .4 },
      { transform: 'scale(1.0)', opacity: 1, offset: .5, easing: 'cubic-bezier(.5,0,.75,0)' },
      { transform: 'scale(1.16)', opacity: 1, offset: .66, easing: 'cubic-bezier(.3,0,.2,1)' },
      { transform: 'scale(.6)', opacity: 0 },
    ], { duration: 640, fill: 'forwards' });
    const burst = 420;
    rings.forEach((r, i) => {
      r.animate([
        { transform: 'scale(1)', strokeWidth: 7 - i * 2.5, opacity: .9 - i * .25 },
        { transform: `scale(${1.6 + i * .35})`, strokeWidth: .5, opacity: 0 },
      ], { duration: 760 + i * 180, delay: burst + i * 120, easing: SOFT, fill: 'forwards' });
    });
    drops.forEach((c, i) => {
      const [, , deg, dist, r] = DROPS[i];
      const a = (deg * Math.PI) / 180, dx = Math.cos(a) * dist, dy = Math.sin(a) * dist;
      c.animate([
        { transform: `translate(0,0) rotate(${deg}deg) scale(0)`, opacity: 1 },
        { transform: `translate(${dx * .45}px,${dy * .45}px) rotate(${deg}deg) scale(${r * 1.5}, ${r * .75})`, opacity: 1, offset: .25 },
        { transform: `translate(${dx * .9}px,${dy * .9}px) rotate(${deg}deg) scale(${r})`, opacity: 1, offset: .6 },
        { transform: `translate(${dx}px,${dy + 8}px) rotate(${deg}deg) scale(${r * .3})`, opacity: 0 },
      ], { duration: 720, delay: burst + 10, easing: SOFT, fill: 'forwards' });
    });
    glow.animate([{ opacity: 0, transform: 'scale(.5)' }, { opacity: 1, transform: 'scale(1)', offset: .3 }, { opacity: 0, transform: 'scale(1.35)' }], { duration: 1100, delay: burst, easing: SOFT, fill: 'forwards' });
    root.querySelector('.like svg').animate([{ transform: 'scale(1)' }, { transform: 'scale(1.2)', offset: .4 }, { transform: 'scale(.95)', offset: .72 }, { transform: 'scale(1)' }], { duration: 460, delay: 340, easing: 'cubic-bezier(.3,.7,.3,1)' });
  }

  root.querySelector('.like-trigger').addEventListener('click', () => trigger());
  root.querySelector('.post-photo').addEventListener('dblclick', (e) => {
    const r = e.currentTarget.getBoundingClientRect();
    trigger(e.clientX - r.left, e.clientY - r.top);
  });
});
```

- **Common mistakes**: using an SVG `feGaussianBlur` + `feColorMatrix` gooey filter that smears the heart and droplets together, squeezing the heart outline into an irregular blob; ripples spreading as perfect circles instead of along the heart outline; the heart scaling up and fading out at constant speed the moment it appears, without the gathering pause of "swell → fill → pop".
- **Reduced motion**: do not play the big heart pop, heart ripples or droplet splash; fill the small heart below with red directly and switch the number to `1,204`.
- **Check**: `--action "click:.like-trigger"`, with `--timeline 1400@.post` for the frame sheet. In the frames the red heart at the center first flattens and swells, fills out, and is popped and vanishes at about `420ms`; at the same moment two red heart ripples spread outward hugging the outline and fling out fine droplets, and the warm halo disperses softly.

## Water ripple (pop)

- **Purpose**: brand and feedback. Physical sensation: the heart swells like a water bubble at the finger, pauses for an instant and is popped and dissolves; at the same moment the photo beneath ripples outward like a water surface with two rings of refraction ripples and crest highlights, then slowly calms. Suitable scenes: double-tap like in photography, painting and design communities, map pin drops, inspiration canvases lighting up highlights.
- **Feel**: the bubble swell uses `cubic-bezier(.3, .7, .3, 1)`, the pop and spread `cubic-bezier(.45, 0, .9, .55)`, total `560ms`; the water refraction is driven frame by frame by [../assets/water.js](../assets/water.js).
- **How**: hand the image to `createWater(canvas, imageUrl, { posX: .5, posY: .55 })` to draw. On double-tap or click, the big heart at the touch point `(x, y)` swells from `scale(0.35)` to `scale(1.16, 1.07)` (`offset: 0.26`), retracts to `scale(0.97, 1.02)` (`offset: 0.38`) and pauses for an instant, then from `offset: 0.46 → 1` grows to `scale(1.8)` with `blur(8px)` and dissolves; at `250ms` (the instant of the pop) and `400ms` call `water.poke(x, y, ...)` twice in a row (main wave `amp: 15, wavelength: 30, speed: 0.22`, secondary wave `amp: 7, wavelength: 22, speed: 0.18`), so the wavefront refracts the image and brightens crests on the side facing the light.
- **Code**: 

```html
<div class="water-card">
  <div class="water-photo">
    <canvas class="water-canvas" aria-label="Pondside dusk sketch"></canvas>
    <div class="water-burst" aria-hidden="true">
      <svg class="water-heart" viewBox="0 0 24 22"><path d="M12 21.2 10.5 19.9C5.2 15.1 1.7 12 1.7 8.1 1.7 5 4.1 2.6 7.2 2.6c1.8 0 3.5.8 4.8 2.2 1.3-1.4 3-2.2 4.8-2.2 3.1 0 5.5 2.4 5.5 5.5 0 3.9-3.5 7-8.8 11.8L12 21.2Z"/></svg>
    </div>
  </div>
  <button class="water-trigger" type="button">Double-tap to pop the water ripple like</button>
</div>
```

```css
.water-card { width: 280px; }
.water-photo { position: relative; height: 156px; margin-bottom: 10px; border-radius: 12px; overflow: hidden; background: #2a2f2b; }
.water-canvas { position: absolute; inset: 0; width: 100%; height: 100%; display: block; }
.water-burst { position: absolute; left: 140px; top: 78px; width: 0; height: 0; pointer-events: none; }
.water-heart { position: absolute; left: -34px; top: -31px; width: 68px; height: 62px; opacity: 0; filter: drop-shadow(0 6px 12px rgba(120,30,30,.35)); }
.water-heart path { fill: #fff; }
.water-trigger { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.water-trigger:active { scale: 0.96; }
```

```js
import { createWater } from './water.js';
import { play, reduced } from './motion-kit.js';

document.querySelectorAll('.water-card').forEach((card) => {
  const canvas = card.querySelector('.water-canvas');
  const heart = card.querySelector('.water-heart');
  const sampleSvg = 'data:image/svg+xml;utf8,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="560" height="320"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#3e5a4b"/><stop offset="55%" stop-color="#22302a"/><stop offset="100%" stop-color="#c8a97e"/></linearGradient></defs><rect width="560" height="320" fill="url(#g)"/><circle cx="390" cy="110" r="46" fill="#faf8f1" fill-opacity="0.28"/><path d="M0 220 Q140 185 280 215 T560 205 V320 H0 Z" fill="#18221e" fill-opacity="0.55"/></svg>');
  const water = createWater(canvas, sampleSvg, { posX: 0.5, posY: 0.5 });

  card.querySelector('.water-trigger').addEventListener('click', () => {
    if (reduced()) return;
    play(heart, [
      { opacity: 0, transform: 'scale(.35)', filter: 'blur(0px)' },
      { opacity: 1, transform: 'scale(1.16, 1.07)', filter: 'blur(0px)', offset: .26, easing: 'cubic-bezier(.3,.7,.3,1)' },
      { opacity: 1, transform: 'scale(.97, 1.02)', filter: 'blur(0px)', offset: .38 },
      { opacity: 1, transform: 'scale(1.02)', filter: 'blur(0px)', offset: .46, easing: 'cubic-bezier(.45,0,.9,.55)' },
      { opacity: 0, transform: 'scale(1.8)', filter: 'blur(8px)' },
    ], { duration: 560 });
    water.poke(140, 78, { delay: 250, amp: 15, wavelength: 30, speed: .22, duration: 1500 });
    water.poke(140, 78, { delay: 400, amp: 7, wavelength: 22, speed: .18, duration: 1200 });
  });
});
```

- **Common mistakes**: the heart scaling up and fading at constant speed the moment it appears, without the beat of "swell and hold first, then be popped"; the water ripple spreading at millisecond 0 together with the heart, so it does not read as ripples raised by the heart bursting.
- **When used as a moving background picture**: a first-screen oil painting or a large landscape, "a whole sheet of water", is easier to overdo than a single like; hold back by the amounts below:
  - For an obliquely viewed water surface pass `squash: 0.4` or so, and the ripple is a flattened ellipse; perfect circles suit only photos viewed head-on.
  - Trigger sparingly: one scroll gesture gives only one ring (scrolling again after stopping for more than `400ms` counts as a new gesture), continuous fast scrolling adds at most one ring every `1.2s`; a pointer sweep must satisfy both "at least `420ms` since the last" and "moved at least `90px`" for one ring; idle drop interval is a random `4–7s`.
  - Keep the amount small: in a background take `amp` `5–10` (about `11` for a click), `speed: 0.12–0.15`, `duration: 1500–2200`; only highlight moments such as a like use `15`.
  - Common mistake: poking continuously on a fixed throttle (every `100–150ms`) during scroll and sweep, so the water keeps trembling and looks like a glitch rather than water.
- **Reduced motion**: `water.js` has a built-in `prefers-reduced-motion: reduce` check; when on, it draws no water ripple and plays no big heart burst, only switching the like state below directly.
- **Check**: `--action "click:.water-trigger"`, plus `--timeline 2000` to record a real-time timeline sheet. In the frames a white heart first swells at the center, at about `250ms` it puffs open and mists away, at the same moment the base image sends out two rings of refraction ripples with highlights, and finally calms back to the original image.

## Liquid fill

- **Purpose**: brand and feedback. Physical sensation: the color is not filled in instantly but rises from the bottom like warm liquid with ripples, swaying as it goes; at the instant it is full the vessel wall bounces lightly, a very faint halo spreads outside, and the number beside it rolls up in step. Suitable scenes: like hearts for works, favorite vessels, habit check-in water cups, charging badges.
- **Feel**: the liquid rises with `420ms cubic-bezier(.3, .7, .2, 1)` and the wave shifts sideways over `420ms`; after filling the wall bounces lightly with `pop` (or `440ms cubic-bezier(.3, .7, .3, 1)`); the number roll uses `snap`.
- **How**: use an SVG `<clipPath>` to cut out the inside of the heart, with a wave path `.wave` wider than the container inside. Unlit, the liquid `.liquid` sits at `translateY(20px)` below the bottom; lit, the liquid rises to `translateY(-2px)` while `.wave` shifts `translateX(-22px)` so the surface sways as it rises; at `300ms` the outer stroke changes to the same color `#d0625a`; at `420ms`, the instant it is full, the whole heart does one light bounce `1 → 1.22 → 0.95 → 1`, and the outer ring `.halo` spreads from `scale(0.5); opacity: 0.9` to `scale(1.5); opacity: 0`.
- **Code**: 

```html
<button class="liquid-like" type="button" data-liked="false">
  <span class="ll-heart" aria-hidden="true">
    <svg viewBox="0 0 24 22">
      <defs><clipPath id="ll-clip"><path d="M12 21.2 10.5 19.9C5.2 15.1 1.7 12 1.7 8.1 1.7 5 4.1 2.6 7.2 2.6c1.8 0 3.5.8 4.8 2.2 1.3-1.4 3-2.2 4.8-2.2 3.1 0 5.5 2.4 5.5 5.5 0 3.9-3.5 7-8.8 11.8L12 21.2Z"/></clipPath></defs>
      <g clip-path="url(#ll-clip)"><g class="ll-liquid"><path class="ll-wave" d="M0 2 Q5.5 0 11 2 T22 2 T33 2 T44 2 T55 2 V40 H0 Z"/></g></g>
      <path class="ll-outline" d="M12 21.2 10.5 19.9C5.2 15.1 1.7 12 1.7 8.1 1.7 5 4.1 2.6 7.2 2.6c1.8 0 3.5.8 4.8 2.2 1.3-1.4 3-2.2 4.8-2.2 3.1 0 5.5 2.4 5.5 5.5 0 3.9-3.5 7-8.8 11.8L12 21.2Z"/>
    </svg>
    <span class="ll-halo"></span>
  </span>
  <span class="ll-count"><span>1,20</span><span class="ll-roll"><b class="from">3</b><b class="to">4</b></span></span>
    <span class="ll-label">likes</span>
</button>
```

```css
.liquid-like { display: inline-flex; align-items: center; gap: 8px; padding: 8px 14px; border: 1px solid #e4e4e7; border-radius: 999px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.liquid-like:active { scale: 0.96; }
.ll-heart { position: relative; width: 22px; height: 20px; }
.ll-heart svg { width: 22px; height: 20px; overflow: visible; }
.ll-outline { fill: none; stroke: #1f2a24; stroke-width: 1.7; transition: stroke 160ms var(--ease-out); }
.ll-wave { fill: #d0625a; translate: 0 0; transition: translate 420ms var(--ease-out); }
.ll-liquid { translate: 0 20px; transition: translate 420ms cubic-bezier(.3, .7, .2, 1); }
.liquid-like[data-liked="true"] .ll-liquid { translate: 0 -2px; }
.liquid-like[data-liked="true"] .ll-wave { translate: -22px 0; }
.liquid-like[data-liked="true"] .ll-outline { stroke: #d0625a; transition-delay: 300ms; }
.ll-halo { position: absolute; left: 50%; top: 50%; width: 30px; height: 30px; margin: -15px; border-radius: 50%; border: 1.5px solid rgba(208,98,90,.55); opacity: 0; pointer-events: none; }
.ll-count { display: inline-flex; height: 18px; overflow: hidden; font-variant-numeric: tabular-nums; font-weight: 600; }
.ll-roll { position: relative; display: inline-block; width: 0.65em; }
.ll-roll b { position: absolute; left: 0; top: 0; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.ll-roll .to { translate: 0 100%; opacity: 0; }
.liquid-like[data-liked="true"] .ll-roll .from { translate: 0 -100%; opacity: 0; }
.liquid-like[data-liked="true"] .ll-roll .to { translate: 0 0; opacity: 1; }
.ll-label { color: #71717a; font-size: 13px; }
@media (prefers-reduced-motion: reduce) { .ll-liquid, .ll-wave, .ll-roll b { transition: none; } }
```

```js
import { play, reduced } from "./motion-kit.js";

document.querySelectorAll('.liquid-like').forEach((btn) => {
  const svg = btn.querySelector('svg');
  const halo = btn.querySelector('.ll-halo');
  btn.addEventListener('click', () => {
    const next = btn.dataset.liked !== 'true';
    btn.dataset.liked = next;
    if (!next || reduced()) return;
    play(svg, [{ transform: 'scale(1)' }, { transform: 'scale(1.22)', offset: .4 }, { transform: 'scale(.95)', offset: .72 }, { transform: 'scale(1)' }], { feel: 'pop', delay: 400 });
    play(halo, [{ opacity: .9, transform: 'scale(.5)' }, { opacity: 0, transform: 'scale(1.5)' }], { feel: 'out', duration: 540, delay: 440 });
  });
});
```

- **Common mistakes**: a liquid surface that is just a straight-up rectangular mask, without the swaying of a crest shifting sideways; the whole heart having finished bouncing at millisecond 0 of the click before the liquid has risen to the top.
- **Reduced motion**: the heart fills red directly and the number switches directly to `1,204`, with no liquid rise or halo.
- **Check**: `--action "click:.liquid-like"`. In the frames the red ripple rises swaying from the bottom of the heart until full, at the instant of overflow the heart bounces lightly and a thin ring spreads, and the last digit rolls up in sync.

## Squash and stretch

- **Purpose**: brand and origin. Physical sensation: a soft rubber round knob or water-drop slider, when moving sideways fast, is stretched along the direction of motion and narrowed slightly vertically, and rounds up and settles when it hits the end and stops, while the track color flows full from one side of the knob like liquid. Suitable scenes: core switches (such as turning on automatic backup), droplet stretch for day/week/month segmented sliders.
- **Feel**: sideways position uses `snap`; the stretch deformation and track fill finish within `280ms`; linked expanding sub-items use `glide`.
- **How**: keep the volume feel approximately conserved (when stretched sideways to `1.28` times, squeeze vertically to `0.88` times). While the knob slides `22px` from left to right, layer on with Web Animations a `scale(1, 1) → scale(1.28, 0.88) → scale(0.95, 1.04) → scale(1, 1)`; the colored fill layer inside the track, with its left side as origin (`transform-origin: left center`), flows full from `scaleX(0)` to `scaleX(1)`.
- **Code**: 

```html
<div class="squash-box" data-on="false">
  <button class="squash-switch" type="button" role="switch" aria-checked="false">
    <span class="sq-label">Auto cloud backup</span>
    <span class="sq-track"><span class="sq-fill"></span><span class="sq-thumb"></span></span>
  </button>
</div>
```

```css
.squash-box { width: 270px; }
.squash-switch { display: flex; align-items: center; justify-content: space-between; width: 100%; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.squash-switch:active { scale: 0.98; }
.sq-track { position: relative; width: 48px; height: 26px; padding: 3px; border-radius: 999px; background: #e4e4e7; overflow: hidden; }
.sq-fill { position: absolute; inset: 0; background: #3e5a4b; transform-origin: left center; scale: 0 1; transition: scale 260ms var(--ease-out); }
.sq-thumb { position: relative; z-index: 1; display: block; width: 20px; height: 20px; border-radius: 50%; background: #fff; box-shadow: 0 1px 3px rgba(0,0,0,.22); translate: 0 0; transition: translate var(--spring-snap-duration) var(--spring-snap); }
.squash-box[data-on="true"] .sq-fill { scale: 1 1; }
.squash-box[data-on="true"] .sq-thumb { translate: 22px 0; }
@media (prefers-reduced-motion: reduce) { .sq-fill, .sq-thumb { transition: none; } }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.squash-box').forEach((box) => {
  const btn = box.querySelector('.squash-switch');
  const thumb = box.querySelector('.sq-thumb');
  btn.addEventListener('click', () => {
    const next = box.dataset.on !== 'true';
    box.dataset.on = next;
    btn.setAttribute('aria-checked', next);
    play(thumb, [
      { transform: 'scale(1, 1)' },
      { transform: 'scale(1.28, 0.88)', offset: 0.42 },
      { transform: 'scale(0.95, 1.04)', offset: 0.78 },
      { transform: 'scale(1, 1)' },
    ], { feel: 'out', duration: 280 });
  });
});
```

- **Common mistakes**: enlarging vertically as well while stretching sideways, so the knob looks like it suddenly swelled a size; pushing the deformation to `2` times or more, like stretching modeling clay.
- **Reduced motion**: the knob and the track base color switch straight into place, with no mid-way stretch and retraction.
- **Check**: `--action "click:.squash-switch"`. In the frames the knob visibly stretches sideways and flattens slightly vertically halfway through the move, the green track base fills left to right in sync, and the knob rounds up and settles on arrival.

## Jelly settle

- **Purpose**: brand and origin. Physical sensation: the instant a newly sent message bubble or a dropped marker arrives, it sits down on the desk like elastic jelly, slightly flattened at the bottom, rebounding once vertically and then stopping cleanly. Suitable scenes: a new message bubble sent in a chat window, a map pin touching down, a card released into a board slot.
- **Feel**: the outer space push-open and the bubble rising use `glide`; settling in place adds a `440ms` two-beat slight elastic deformation.
- **How**: use an outer `grid-template-rows: 0fr → 1fr` to push the old messages above smoothly upward; the new bubble rises into place from `translate: 0 14px; scale: 0.96; opacity: 0` with the bottom-right corner as the pivot (`transform-origin: 100% 100%`), and during the settle phase (at `140ms`) adds `scale(1, 1) → scale(1.04, 0.94) → scale(0.98, 1.02) → scale(1, 1)`, with deformation no more than `6%` and rebounding only once.
- **Code**: 

```html
<div class="jelly-chat" data-sent="false">
  <div class="jc-stream">
    <div class="jc-bubble is-in">Is the first-screen motion sample ready?</div>
    <div class="jc-row-new"><div><div class="jc-bubble is-out">Sent the draft to the group, look at the first screen first</div></div></div>
  </div>
  <button class="jc-send" type="button">Send message bubble</button>
</div>
```

```css
.jelly-chat { width: 280px; }
.jc-stream { display: flex; flex-direction: column; justify-content: flex-end; gap: 8px; height: 118px; margin-bottom: 10px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 12px; background: #faf8f1; overflow: hidden; }
.jc-bubble { max-width: 82%; padding: 8px 12px; font-size: 13px; line-height: 1.45; }
.jc-bubble.is-in { align-self: flex-start; border-radius: 14px 14px 14px 4px; background: #eceae2; color: #1f2a24; }
.jc-bubble.is-out { align-self: flex-end; border-radius: 14px 14px 4px 14px; background: #3e5a4b; color: #f6f8f4; transform-origin: 100% 100%; opacity: 0; translate: 0 14px; scale: 0.96; transition: opacity 200ms var(--ease-out), translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide); }
.jc-row-new { display: grid; grid-template-rows: 0fr; transition: grid-template-rows var(--spring-glide-duration) var(--spring-glide); }
.jc-row-new > div { min-height: 0; display: flex; flex-direction: column; align-items: flex-end; }
.jelly-chat[data-sent="true"] .jc-row-new { grid-template-rows: 1fr; }
.jelly-chat[data-sent="true"] .jc-bubble.is-out { opacity: 1; translate: 0 0; scale: 1; }
.jc-send { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.jc-send:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .jc-row-new, .jc-bubble.is-out { translate: 0 0; scale: 1; transition: none; } }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.jelly-chat').forEach((chat) => {
  const out = chat.querySelector('.jc-bubble.is-out');
  chat.querySelector('.jc-send').addEventListener('click', () => {
    chat.dataset.sent = 'false';
    void chat.offsetWidth;
    chat.dataset.sent = 'true';
    play(out, [
      { transform: 'scale(1, 1)' },
      { transform: 'scale(1.05, 0.94)', offset: 0.45 },
      { transform: 'scale(0.98, 1.02)', offset: 0.76 },
      { transform: 'scale(1, 1)' },
    ], { feel: 'out', duration: 420, delay: 130 });
  });
});
```

- **Common mistakes**: the old messages above jumping up a stretch stiffly instead of being pushed up smoothly; the bubble wobbling three or four times like a water balloon so the text inside cannot be read right away.
- **Reduced motion**: old messages and the new bubble go straight into place, with no push-up or jelly rebound.
- **Check**: `--action "click:.jc-send"`. In the frames the gray bubble above is pushed up smoothly, the green bubble rises from the bottom right, and on arrival does one very restrained squash rebound and goes still quickly.

## Paper plane flies off

- **Purpose**: feedback and brand. Physical sensation: on pressing the send button, the folded-paper arrow inside first gathers force with a press toward the lower back, and on release flies out of the button to the upper right like a paper plane, leaving a faint trail before it disperses, after which a new arrow rises from below into place. Suitable scenes: chat send button, comment publish, mail or ticket delivery.
- **Feel**: gather press `90ms --ease-out`; breaking out of the frame `380ms cubic-bezier(.22, .8, .36, 1)`; the new arrow rising into place uses `snap`.
- **How**: put an arrow SVG and a diagonal trail line inside the send button. On click the arrow first presses to `translate(-2px, 2px) scale(0.88)` (`offset: 0.2`), then flies toward the upper right to `translate(22px, -22px) scale(0.72)` while lowering its opacity (`offset: 0.65`), and the trail line flashes once in sync; finally from `offset: 0.68 → 1` it rises from the lower left `translate(-10px, 10px)` back to the original `0 0`.
- **Code**: 

```html
<button class="plane-btn" type="button">
  <span class="plane-circle" aria-hidden="true">
    <i class="plane-trail"></i>
    <svg class="plane-ico" viewBox="0 0 16 16"><path d="M2.5 7.6 13.5 2.5 10.2 13.5 7.6 9.2 2.5 7.6ZM7.6 9.2 13.5 2.5"/></svg>
  </span>
    <span class="plane-text">Send draft</span>
</button>
```

```css
.plane-btn { display: inline-flex; align-items: center; gap: 10px; padding: 8px 16px 8px 10px; border: 1px solid #d4d4d8; border-radius: 999px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.plane-btn:active { scale: 0.96; }
.plane-circle { position: relative; display: grid; place-items: center; width: 32px; height: 32px; border-radius: 50%; background: #3e5a4b; color: #fff; overflow: hidden; }
.plane-ico { width: 15px; height: 15px; fill: none; stroke: currentColor; stroke-width: 1.6; stroke-linecap: round; stroke-linejoin: round; }
.plane-trail { position: absolute; width: 14px; height: 1.5px; border-radius: 2px; background: rgba(255,255,255,.75); rotate: -45deg; translate: -6px 6px; opacity: 0; }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.plane-btn').forEach((btn) => {
  const ico = btn.querySelector('.plane-ico');
  const trail = btn.querySelector('.plane-trail');
  const text = btn.querySelector('.plane-text');
  btn.addEventListener('click', () => {
    text.textContent = 'Flown out and delivered';
    play(ico, [
      { transform: 'translate(0, 0) scale(1)', opacity: 1 },
      { transform: 'translate(-2px, 2px) scale(.88)', opacity: 1, offset: .18 },
      { transform: 'translate(22px, -22px) scale(.72)', opacity: 0, offset: .62 },
      { transform: 'translate(-12px, 12px) scale(.85)', opacity: 0, offset: .66 },
      { transform: 'translate(0, 0) scale(1)', opacity: 1 },
    ], { feel: 'out', duration: 620 });
    play(trail, [
      { opacity: 0, transform: 'translate(-6px, 6px) scaleX(.4)' },
      { opacity: .85, transform: 'translate(2px, -2px) scaleX(1.1)', offset: .38 },
      { opacity: 0, transform: 'translate(10px, -10px) scaleX(.2)' },
    ], { feel: 'out', duration: 420 });
  });
});
```

- **Common mistakes**: no gathering press toward the lower back first, flying out stiffly; after flying out the button is left empty for a long time with no new icon filling in.
- **Reduced motion**: the icon stays in place and only the text is updated to confirm it was sent.
- **Check**: `--action "click:.plane-btn"`. In the frames the paper plane first shrinks slightly toward the lower left to gather force, then sweeps out to the upper right and lights a diagonal trail, and in the last stretch a new arrow rises smoothly from the lower left back to the center of the circle.

## Swallow (shopping bag)

- **Purpose**: origin and brand. Physical sensation: a product shrinks into a small circle with speed and is thrown along an upward-arching parabola into the shopping bag at the upper right, stretching slightly along the velocity direction on the way; the instant it drops into the bag mouth, the bag sinks down and bulges sideways as if it swallowed something, then bounces back, and the badge number drops in from above with a light bounce. Suitable scenes: e-commerce add to bag, material saved to a favorites folder, a file filed into a box.
- **Feel**: parabolic flight `580ms` (horizontal decelerates `cubic-bezier(.25, .8, .35, 1)`, vertical first goes up then accelerates down `cubic-bezier(.6, -0.35, .8, .6)`); the bag's swallow rebound `380ms`; the badge and button text switch use `snap`.
- **How**: compose the arc from two nested nodes: the outer `.gulp-fly` carries horizontal displacement `dx`, the inner `i` carries vertical displacement `dy` and shrinks from `scale(1)` to `scale(0.34)`, adding a little stretch `scale(1.14, 0.88)` midway. At `540ms`, when the flight reaches the bag mouth, let the shopping bag SVG do one swallow deformation: `translateY(0) scale(1)` → `translateY(3px) scale(1.18, 0.86)` → `translateY(-1px) scale(0.95, 1.05)` → `translateY(0) scale(1)`, and the badge number rolls from `1` to `2`.
- **Code**: 

```html
<div class="gulp-shop" data-count="1" data-added="false">
  <div class="gs-top">
    <span class="gs-title">Misty-green ewer · ¥268</span>
    <span class="gs-bag">
      <svg viewBox="0 0 20 20"><path d="M4 7h12l-1 10H5L4 7Z"/><path d="M7.5 7V5.5a2.5 2.5 0 0 1 5 0V7"/></svg>
      <span class="gs-badge"><b class="n-old">1</b><b class="n-new">2</b></span>
    </span>
  </div>
  <div class="gs-body">
    <div class="gs-thumb"></div>
    <button class="gs-add" type="button"><span class="t-add">Add to bag</span><span class="t-done">✓ Added</span></button>
  </div>
  <span class="gs-fly" aria-hidden="true"><i></i></span>
</div>
```

```css
.gulp-shop { position: relative; width: 290px; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.gs-top { display: flex; align-items: center; justify-content: space-between; padding-bottom: 10px; margin-bottom: 12px; border-bottom: 1px solid #efede6; font-size: 13px; font-weight: 600; }
.gs-bag { position: relative; width: 26px; height: 26px; display: grid; place-items: center; }
.gs-bag svg { width: 20px; height: 20px; fill: none; stroke: #1f2a24; stroke-width: 1.6; stroke-linejoin: round; transform-origin: 50% 80%; }
.gs-badge { position: absolute; top: -4px; right: -6px; width: 16px; height: 16px; border-radius: 50%; background: #3e5a4b; color: #fff; font-size: 10px; line-height: 16px; text-align: center; overflow: hidden; }
.gs-badge b { position: absolute; inset: 0; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 160ms var(--ease-out); }
.gs-badge .n-new { translate: 0 -100%; opacity: 0; }
.gulp-shop[data-count="2"] .gs-badge .n-old { translate: 0 100%; opacity: 0; }
.gulp-shop[data-count="2"] .gs-badge .n-new { translate: 0 0; opacity: 1; }
.gs-body { display: flex; align-items: center; justify-content: space-between; gap: 14px; }
.gs-thumb { width: 52px; height: 52px; border-radius: 8px; background: linear-gradient(135deg, #5f7f6c, #22302a); }
.gs-add { position: relative; flex: 1; height: 38px; border: 0; border-radius: 999px; background: #22302a; color: #faf8f1; font: inherit; font-size: 13px; cursor: pointer; overflow: hidden; transition: scale 100ms var(--ease-out), background-color 200ms var(--ease-out); }
.gs-add:active { scale: 0.96; }
.gs-add span { position: absolute; inset: 0; display: grid; place-items: center; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 160ms var(--ease-out); }
.gs-add .t-done { translate: 0 75%; opacity: 0; }
.gulp-shop[data-added="true"] .gs-add { background: #3e5a4b; }
.gulp-shop[data-added="true"] .t-add { translate: 0 -75%; opacity: 0; }
.gulp-shop[data-added="true"] .t-done { translate: 0 0; opacity: 1; }
.gs-fly { position: absolute; z-index: 5; left: 40px; top: 76px; width: 34px; height: 34px; margin: -17px 0 0 -17px; pointer-events: none; opacity: 0; }
.gs-fly i { position: absolute; inset: 0; border-radius: 50%; background: linear-gradient(135deg, #5f7f6c, #22302a); box-shadow: 0 6px 14px rgba(31,41,38,.25); }
@media (prefers-reduced-motion: reduce) { .gs-badge b, .gs-add span { translate: 0 0; transition: none; } }
```

```js
import { play, reduced } from "./motion-kit.js";

document.querySelectorAll('.gulp-shop').forEach((shop) => {
  const fly = shop.querySelector('.gs-fly');
  const dot = fly.querySelector('i');
  const bagSvg = shop.querySelector('.gs-bag svg');
  shop.querySelector('.gs-add').addEventListener('click', () => {
    shop.dataset.added = 'true';
    if (reduced()) { shop.dataset.count = '2'; return; }
    const s = shop.getBoundingClientRect();
    const from = shop.querySelector('.gs-thumb').getBoundingClientRect();
    const to = shop.querySelector('.gs-bag').getBoundingClientRect();
    const x0 = from.left - s.left + from.width / 2, y0 = from.top - s.top + from.height / 2;
    const dx = to.left - s.left + to.width / 2 - x0, dy = to.top - s.top + to.height / 2 - y0;
    fly.style.left = `${x0}px`; fly.style.top = `${y0}px`;
    fly.animate([{ opacity: 0, translate: '0 0' }, { opacity: 1, offset: .12 }, { opacity: 1, offset: .85 }, { opacity: 0, translate: `${dx}px 0` }], { duration: 560, easing: 'cubic-bezier(.25,.8,.35,1)' });
    dot.animate([{ translate: '0 0', transform: 'scale(1, 1)' }, { transform: 'scale(1.14, .88)', offset: .45 }, { translate: `0 ${dy}px`, transform: 'scale(.32, .32)' }], { duration: 560, easing: 'cubic-bezier(.6,-0.35,.8,.6)' });
    setTimeout(() => {
      shop.dataset.count = '2';
      play(bagSvg, [
        { transform: 'translateY(0) scale(1, 1)' },
        { transform: 'translateY(3px) scale(1.18, 0.86)', offset: .36 },
        { transform: 'translateY(-1px) scale(0.95, 1.05)', offset: .72 },
        { transform: 'translateY(0) scale(1, 1)' },
      ], { feel: 'out', duration: 380 });
    }, 520);
  });
});
```

- **Common mistakes**: the small circle sliding into the bag at constant speed along a stiff diagonal line; the badge already turning to `2` while the circle is still in mid-air; the bag only scaling up, without the swallowing feel of sinking down and flattening.
- **Reduced motion**: do not play the small circle's flight or the bag deformation; on click switch directly to "Added" and the badge `2`.
- **Check**: `--action "click:.gs-add"`, or add `--timeline 2000` to record a real-time timeline sheet. The small circle arches up then accelerates into the upper-right bag mouth, the bag sinks, bulges and bounces back at the instant of arrival, and the badge number drops in from above at the same time.

## Sun turns into moon

- **Purpose**: feedback and brand. Physical sensation: on switching to night, the sun first retracts its rays into the disc while an invisible circle slides in from the upper right and "bites" the sun into a crescent moon, three small stars light up at the top bar corner, flicker once and then go still. Suitable scenes: day/night mode switch, reader eye-care night-reading toggle, sleep mode.
- **Feel**: ray retraction uses `180ms --ease-exit`; the mask circle biting in to form the moon uses `snap`; the three stars lighting use `420ms --ease-out` (flicker once only).
- **How**: use a white base plus a black knock-out circle `<circle class="bite"/>` inside an SVG `<mask>` over the sun disc. In day state the knock-out circle rests at the upper right `(20, 3)` without touching the disc, and the 8 rays are `scale: 1`; switching to night, the rays shrink to `scale: 0.4; rotate: -45deg; opacity: 0`, the knock-out circle slides with `--spring-snap` to `(14.5, 8.5)` and bites the disc into a crescent; the three stars beside it light from `scale: 0.5; opacity: 0` to `1.15` staggered by `40ms` and settle at `1`.
- **Code**: 

```html
<button class="celestial-btn" type="button" data-night="false" aria-label="Toggle day and night mode">
  <svg class="cb-sky" viewBox="0 0 24 24" aria-hidden="true">
    <defs>
      <mask id="moon-bite">
        <rect width="24" height="24" fill="#fff"/>
        <circle class="cb-bite" cx="20" cy="4" r="5.2" fill="#000"/>
      </mask>
    </defs>
    <g class="cb-rays" stroke="currentColor" stroke-width="1.7" stroke-linecap="round">
      <line x1="12" y1="2.2" x2="12" y2="4.2"/><line x1="12" y1="19.8" x2="12" y2="21.8"/>
      <line x1="2.2" y1="12" x2="4.2" y2="12"/><line x1="19.8" y1="12" x2="21.8" y2="12"/>
      <line x1="5.1" y1="5.1" x2="6.5" y2="6.5"/><line x1="17.5" y1="17.5" x2="18.9" y2="18.9"/>
      <line x1="18.9" y1="5.1" x2="17.5" y2="6.5"/><line x1="6.5" y1="17.5" x2="5.1" y2="18.9"/>
    </g>
    <circle class="cb-disc" cx="12" cy="12" r="5.2" fill="currentColor" mask="url(#moon-bite)"/>
    <g class="cb-stars" fill="currentColor">
      <circle class="s1" cx="4.5" cy="6" r="1"/><circle class="s2" cx="19" cy="17.5" r="0.85"/><circle class="s3" cx="6" cy="18.5" r="0.75"/>
    </g>
  </svg>
  <span class="cb-text">Day studio</span>
</button>
```

```css
.celestial-btn { display: inline-flex; align-items: center; gap: 10px; padding: 9px 16px; border: 1px solid #d4d4d8; border-radius: 999px; background: #faf8f1; color: #1f2a24; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 240ms var(--ease-out), color 240ms var(--ease-out), border-color 240ms var(--ease-out); }
.celestial-btn:active { scale: 0.96; }
.cb-sky { width: 22px; height: 22px; overflow: visible; }
.cb-rays { transform-origin: 12px 12px; scale: 1; rotate: 0deg; opacity: 1; transition: scale 180ms var(--ease-out), rotate var(--spring-snap-duration) var(--spring-snap), opacity 160ms var(--ease-out); }
.cb-disc { transform-origin: 12px 12px; scale: 1; transition: scale var(--spring-snap-duration) var(--spring-snap); }
.cb-bite { translate: 0 0; transition: translate var(--spring-snap-duration) var(--spring-snap); }
.cb-stars circle { transform-origin: center; opacity: 0; scale: 0.5; transition: opacity 140ms var(--ease-exit), scale 140ms var(--ease-exit); }
.celestial-btn[data-night="true"] { background: #1f2a24; color: #faf8f1; border-color: #3e5a4b; }
.celestial-btn[data-night="true"] .cb-rays { scale: 0.45; rotate: -45deg; opacity: 0; transition: scale 160ms var(--ease-exit), rotate 160ms var(--ease-exit), opacity 130ms var(--ease-exit); }
.celestial-btn[data-night="true"] .cb-disc { scale: 1.12; }
.celestial-btn[data-night="true"] .cb-bite { translate: -5.2px 4.6px; }
.celestial-btn[data-night="true"] .cb-stars circle { opacity: 0.9; scale: 1; transition: opacity 220ms 140ms var(--ease-out), scale var(--spring-pop-duration) 140ms var(--spring-pop); }
.celestial-btn[data-night="true"] .cb-stars .s2 { transition-delay: 190ms; }
.celestial-btn[data-night="true"] .cb-stars .s3 { transition-delay: 240ms; }
@media (prefers-reduced-motion: reduce) { .celestial-btn, .cb-rays, .cb-disc, .cb-bite, .cb-stars circle { transition: none; } }
```

```js
document.querySelectorAll('.celestial-btn').forEach((btn) => {
  const text = btn.querySelector('.cb-text');
  btn.addEventListener('click', () => {
    const night = btn.dataset.night !== 'true';
    btn.dataset.night = night;
    text.textContent = night ? 'Dusk reading' : 'Day studio';
  });
});
```

- **Common mistakes**: stacking a sun SVG and a moon SVG and crossfading, so the middle frames become a smeared blur; hanging `infinite` on the small stars so they twinkle forever in the top bar.
- **Reduced motion**: switch the crescent mask position and dark base color directly, without the ray rotation or the star pop-out.
- **Check**: `--action "click:.celestial-btn"`. In the frames the sun's rays first retract inward while the mask circle slides in from the upper right and bites the disc into a crescent, then the three small stars light up with light bounces in turn and go still.

## Sheen sweep

- **Purpose**: brand and feedback. Physical sensation: a soft diagonal reflection sweeps across the surface from left to right, like a metal nameplate or laminated art card swept by window light, then clears away cleanly; if used for content loading, after the sheen passes the placeholder block condenses from slightly blurred into sharp text and image, with the position not jumping at all. Suitable scenes: badge or membership benefit unlock, a single gloss sweep before content finishes loading, generation of an important credential.
- **Feel**: the sheen band sweeps with `520ms cubic-bezier(.22, 1, .36, 1)`; the content de-blur reveal uses `280ms --ease-out`.
- **How**: put a `pointer-events: none` `.sheen-band` layer in the card with background `linear-gradient(110deg, transparent 32%, rgba(255,255,255,.55) 50%, transparent 68%)`, initially `translate: -130% 0`. On trigger slide once to `translate: 130% 0` (**sweep only once**, no loop); if combined with a skeleton-to-content swap, at the halfway point of the sweep (`220ms`) let the real content condense in place from `filter: blur(5px); opacity: 0` to `blur(0); opacity: 1`.
- **Code**: 

```html
<div class="sheen-reveal" data-ready="false">
  <div class="sr-card">
    <span class="sr-band" aria-hidden="true"></span>
    <div class="sr-skel" aria-hidden="true"><i></i><b></b><em></em></div>
    <div class="sr-real">
      <span class="sr-badge">Verified collectible</span>
      <strong>Streams and Mountains · handscroll detail</strong>
    </div>
  </div>
  <button class="sr-btn" type="button">Sheen-reveal content</button>
</div>
```

```css
.sheen-reveal { width: 280px; }
.sr-card { position: relative; height: 92px; margin-bottom: 10px; padding: 14px 16px; border: 1px solid #d4d4d8; border-radius: 12px; background: #faf8f1; overflow: hidden; display: grid; align-items: center; }
.sr-band { position: absolute; inset: -20%; z-index: 3; pointer-events: none; background: linear-gradient(110deg, transparent 34%, rgba(255,255,255,.72) 50%, transparent 66%); translate: -130% 0; }
.sheen-reveal[data-ready="true"] .sr-band { translate: 130% 0; transition: translate 520ms cubic-bezier(.22, 1, .36, 1); }
.sr-skel, .sr-real { grid-area: 1 / 1; }
.sr-skel { display: grid; gap: 8px; transition: opacity 180ms 180ms var(--ease-exit); }
.sr-skel i { width: 64px; height: 14px; border-radius: 4px; background: #e4e2d8; }
.sr-skel b { width: 170px; height: 18px; border-radius: 4px; background: #e4e2d8; }
.sr-skel em { width: 120px; height: 12px; border-radius: 4px; background: #eae8df; }
.sr-real { display: grid; gap: 4px; opacity: 0; filter: blur(5px); transition: opacity 280ms 200ms var(--ease-out), filter 280ms 200ms var(--ease-out); }
.sr-badge { justify-self: start; padding: 2px 8px; border-radius: 999px; background: #dfe6dc; color: #3e5a4b; font-size: 11px; font-weight: 600; }
.sheen-reveal[data-ready="true"] .sr-skel { opacity: 0; pointer-events: none; }
.sheen-reveal[data-ready="true"] .sr-real { opacity: 1; filter: blur(0); }
.sr-btn { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sr-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .sr-band { display: none; } .sr-skel, .sr-real { filter: none; transition: opacity 120ms var(--ease-out); } }
```

```js
document.querySelectorAll('.sheen-reveal').forEach((box) => {
  box.querySelector('.sr-btn').addEventListener('click', () => {
    box.dataset.ready = 'false';
    void box.offsetWidth;
    box.dataset.ready = 'true';
  });
});
```

- **Common mistakes**: hanging `animation: shimmer 1.5s infinite` on a button or skeleton so it flashes endlessly; the placeholder block and the real content having different heights, so at the moment of reveal the layout below jumps a stretch.
- **Reduced motion**: hide the sheen band, remove the blur filter, and let the placeholder block and real content only fade in and out in place for `120ms`.
- **Check**: `--action "click:.sr-btn"`. In the frames a diagonal white light sweeps across the card from left to right, the placeholder block becomes sharp text and image wherever the band passes, and the outer frame size does not move at all.

## Star twinkle

- **Purpose**: feedback and brand. Physical sensation: after the progress ring fills, the ring itself gathers inward and folds into a check mark; at the instant the check is drawn, 6 very fine light points burst gently around, spread a short distance, flash and disperse within half a second. Suitable scenes: file upload complete, milestone reached, export or validation all passed.
- **Feel**: ring fills `340ms --ease-out`; check drawn `220ms 240ms --ease-out`; the 6 light points spread `460ms cubic-bezier(.2, .8, .3, 1)`.
- **How**: use one SVG to hold the ring `<circle>` (`stroke-dasharray: 63`) and the check `<path>` (`stroke-dasharray: 18`). After trigger the ring first runs from `stroke-dashoffset: 63` to `0` and shrinks slightly to `0.92`, then at `240ms` the central check is drawn; as the check is put down, 6 `4px` light points arranged at `60deg` push out from radius `8px` to `21px` with opacity going `1` to `0` (flash only once).
- **Code**: 

```html
<button class="spark-upload" type="button" data-done="false">
  <span class="su-icon" aria-hidden="true">
    <svg viewBox="0 0 24 24">
      <circle class="su-ring" cx="12" cy="12" r="10"/>
      <path class="su-tick" d="M7.5 12.3 10.6 15.4 16.8 8.8"/>
    </svg>
    <span class="su-sparks">
      <i style="--a:0deg"></i><i style="--a:60deg"></i><i style="--a:120deg"></i>
      <i style="--a:180deg"></i><i style="--a:240deg"></i><i style="--a:300deg"></i>
    </span>
  </span>
  <span class="su-label">Upload album-original.pdf</span>
</button>
```

```css
.spark-upload { display: inline-flex; align-items: center; gap: 10px; padding: 9px 16px; border: 1px solid #d4d4d8; border-radius: 999px; background: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.spark-upload:active { scale: 0.96; }
.su-icon { position: relative; width: 24px; height: 24px; display: grid; place-items: center; }
.su-icon svg { width: 24px; height: 24px; fill: none; stroke: #3e5a4b; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
.su-ring { stroke-dasharray: 63; stroke-dashoffset: 48; transform-origin: center; rotate: -90deg; transition: stroke-dashoffset 320ms var(--ease-out), fill 180ms 240ms var(--ease-out); }
.su-tick { stroke: #3e5a4b; stroke-dasharray: 18; stroke-dashoffset: 18; transition: stroke-dashoffset 220ms 240ms var(--ease-out); }
.spark-upload[data-done="true"] { border-color: #3e5a4b; }
.spark-upload[data-done="true"] .su-ring { stroke-dashoffset: 0; }
.spark-upload[data-done="true"] .su-tick { stroke-dashoffset: 0; }
.su-sparks { position: absolute; inset: 0; pointer-events: none; }
.su-sparks i { position: absolute; left: 50%; top: 50%; width: 4px; height: 4px; margin: -2px; border-radius: 50%; background: #3e5a4b; opacity: 0; transform: rotate(var(--a)) translateY(-8px) scale(0.4); }
@media (prefers-reduced-motion: reduce) { .su-ring, .su-tick { transition: none; } .su-sparks { display: none; } }
```

```js
import { play, reduced } from "./motion-kit.js";

document.querySelectorAll('.spark-upload').forEach((btn) => {
  const label = btn.querySelector('.su-label');
  const dots = [...btn.querySelectorAll('.su-sparks i')];
  btn.addEventListener('click', () => {
    btn.dataset.done = 'false';
    void btn.offsetWidth;
    btn.dataset.done = 'true';
    label.textContent = 'Uploaded · album-original.pdf';
    if (reduced()) return;
    dots.forEach((dot) => {
      play(dot, [
        { opacity: 0, transform: `rotate(${dot.style.getPropertyValue('--a')}) translateY(-8px) scale(.4)` },
        { opacity: 1, transform: `rotate(${dot.style.getPropertyValue('--a')}) translateY(-16px) scale(1)`, offset: .35 },
        { opacity: 0, transform: `rotate(${dot.style.getPropertyValue('--a')}) translateY(-22px) scale(.2)` },
      ], { feel: 'out', duration: 460, delay: 260 });
    });
  });
});
```

- **Common mistakes**: bursting out dozens of red-yellow-blue-green confetti pieces that fill the whole screen for over two seconds; the light points having burst before the check is even drawn.
- **Reduced motion**: the ring and check show directly in their completed state, with no stroke drawing or sparkle spread.
- **Check**: `--action "click:.spark-upload"`. In the frames the ring first fills clockwise, then the check is drawn at the center, and at the instant of the check being put down 6 fine teal light points spread around and quickly disperse.
