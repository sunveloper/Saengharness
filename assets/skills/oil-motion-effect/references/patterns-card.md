# Card motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Card stack swipe away](#card-stack-swipe-away)
- [Fan out](#fan-out)
- [Flip card (with sheen)](#flip-card-with-sheen)
- [Ring carousel](#ring-carousel)
- [Scroll stacking](#scroll-stacking)
- [Card expands into full page](#card-expands-into-full-page)
- [Card hover tilt and sheen](#card-hover-tilt-and-sheen)
- [Accordion horizontal cards](#accordion-horizontal-cards)

## Card stack swipe away

- **Purpose**: origin and feedback. Whichever way you fling, the top card flies out that way with a tilt, and the card below rises to the top to take over.
- **Feel**: while following, write offset and tilt directly; flying out or springing back after release uses `glide` with the release velocity; the cards below rise with `glide`.
- **How**: three cards are stacked, the 2nd and 3rd smaller and lower. The top card is dragged horizontally with `drag()`, its tilt following at `offset × 0.06deg` (capped at `±12deg`). On release look at the velocity-projected landing point: beyond `80px` it flies out to that side (to `±260px`, more transparent the farther), otherwise it springs back; so a short but fast fling still throws it away. The moment it is decided to fly out, the two cards below start advancing at once, without waiting for the top card to finish. Once the top card settles it moves to the back of the queue and the next card becomes the new top.
- **Code**:

```html
<div class="deck-swipe">
  <div class="deck-stage">
    <article class="deck-card" data-pos="0"><strong>Lakeside studio · late spring</strong><span>1.2 km away · garden sketching</span></article>
    <article class="deck-card" data-pos="1"><strong>Spring well · morning mist</strong><span>2.8 km away · mountain tea house</span></article>
    <article class="deck-card" data-pos="2"><strong>Creek grove · stream</strong><span>4.5 km away · stepping-stone trail</span></article>
  </div>
  <button class="deck-toss" type="button">Swipe away the top card</button>
</div>
```

```css
.deck-swipe { width: 280px; }
.deck-stage { position: relative; height: 146px; margin-bottom: 12px; }
.deck-card { position: absolute; inset: 0 0 24px 0; display: grid; align-content: space-between; padding: 14px 16px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; box-shadow: 0 8px 20px -10px rgba(24,24,27,.14); transform-origin: 50% 90%; user-select: none; transition: translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide), opacity 220ms var(--ease-out); }
.deck-card span { font-size: 12.5px; color: #71717a; }
.deck-card[data-pos="0"] { z-index: 3; scale: 1; translate: 0 0; opacity: 1; cursor: grab; }
.deck-card[data-pos="1"] { z-index: 2; scale: 0.94; translate: 0 10px; opacity: 0.82; }
.deck-card[data-pos="2"] { z-index: 1; scale: 0.88; translate: 0 20px; opacity: 0.56; }
.deck-card[data-live="true"] { z-index: 4; transition: none; } /* in hand or flying: offset, tilt and opacity are written directly by script */
.deck-toss { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.deck-toss:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .deck-card { transition: none; } }
```

```js
import { drag } from "./motion-kit.js";

document.querySelectorAll('.deck-swipe').forEach((box) => {
  const cards = [...box.querySelectorAll('.deck-card')];
  const OUT = 260, DECIDE = 80;
  let ctl = null, leaving = false;
  const topCard = () => cards.find((c) => c.dataset.pos === '0');
  const advance = (top) => cards.forEach((c) => { if (c !== top) c.dataset.pos = String(Number(c.dataset.pos) - 1); });
  const bind = () => {
    const top = topCard();
    const grab = () => { top.dataset.live = 'true'; };
    top.addEventListener('pointerdown', grab);
    ctl = drag(top, {
      axis: 'x', min: -OUT, max: OUT,
      onMove: (x) => {
        top.style.rotate = `${Math.max(-12, Math.min(12, x * 0.06))}deg`;
        top.style.opacity = String(1 - Math.min(1, Math.max(0, (Math.abs(x) - DECIDE) / (OUT - DECIDE))));
      },
      onRelease: ({ projected }) => {
        if (Math.abs(projected) <= DECIDE) return 0;
        leaving = true;
        top.style.pointerEvents = 'none'; // a card already flung away cannot be grabbed back
        advance(top);                      // the two cards below start advancing now
        return Math.sign(projected) * OUT;
      },
      onSettle: (x) => {
        if (x === 0) { delete top.dataset.live; return; }
        ctl.destroy();
        top.removeEventListener('pointerdown', grab);
        top.style.translate = top.style.rotate = top.style.opacity = top.style.pointerEvents = '';
        top.dataset.pos = '2';            // still live (no transition): appears directly at the back, never flying back from afar
        void top.offsetWidth;
        delete top.dataset.live;
        leaving = false;
        bind();
      },
    });
  };
  bind();
  box.querySelector('.deck-toss').addEventListener('click', () => {
    if (leaving) return;
    const top = topCard();
    leaving = true;
    top.dataset.live = 'true';
    top.style.pointerEvents = 'none';
    advance(top);
    ctl.set(OUT);
  });
});
```

- **Common mistakes**: the top card just vanishes in place with `opacity: 0`, so you cannot tell where it was flung; the card below waits for the top card to fully disappear and then hard-jumps to `scale(1)`; a `300ms` transition during drag makes the card sluggish; looking only at how far it was dragged, not how fast it was flung; only a button can swipe it away, the finger cannot drag it.
- **Reduced motion**: following the finger stays; after release or a button click, no fling arc or rotation, just switch the stacking order of the three cards.
- **Check**: `--action "click:.deck-toss"`. In the frames the top card flies out tilted to the right while the 2nd card scales up smoothly to the top, and the card returning to the back does not flicker. Confirm by hand: a short drag with a light flick throws it away; dragging out and slowly back before release springs the card back and the two below do not move.

## Fan out

- **Purpose**: guidance and brand. Like holding a stack of photos: one click spreads them along an arc one by one, and clicking the middle one lifts it alone toward you.
- **Feel**: spreading and lifting the pick use `glide`; the other cards fold back with `220ms --ease-exit`.
- **How**: 5 cards are stacked in one spot with the rotation pivot below the card bottom (`transform-origin: 50% 125%`). When spreading, card index `i` (`-2` to `2`) rotates `i * 9deg` (`-18deg` to `18deg`), shifts horizontally `i * 26px`, and the sides press out an arc by `Math.abs(i) * 4px`, each card staggered `25ms`. Clicking again enters the picked state: the middle card straightens, rises `-16px` and scales to `1.04`, while the other 4 retreat behind (`scale: 0.92; opacity: 0.45`).
- **Code**:

```html
<div class="fan-box" data-state="stack">
  <div class="fan-stage">
    <div class="fan-card" style="--i:-2;--d:0ms"><span>01</span><b>Lake morning mist</b></div>
    <div class="fan-card" style="--i:-1;--d:25ms"><span>02</span><b>Pine forest steps</b></div>
    <div class="fan-card is-hero" style="--i:0;--d:50ms"><span>03</span><b>Celadon ewer</b></div>
    <div class="fan-card" style="--i:1;--d:75ms"><span>04</span><b>Dusk studio</b></div>
    <div class="fan-card" style="--i:2;--d:100ms"><span>05</span><b>Sunset causeway</b></div>
  </div>
  <button class="fan-btn" type="button">Spread the cards</button>
</div>
```

```css
.fan-box { width: 290px; }
.fan-stage { position: relative; height: 150px; margin-bottom: 12px; display: grid; place-items: center; }
.fan-card { position: absolute; width: 108px; height: 126px; padding: 10px; border: 1px solid #d4d4d8; border-radius: 10px; background: #fff; box-shadow: 0 6px 16px -8px rgba(24,24,27,.18); display: flex; flex-direction: column; justify-content: space-between; transform-origin: 50% 125%; translate: 0 0; rotate: calc(var(--i) * 1.5deg); scale: 1; transition: translate var(--spring-glide-duration) var(--d) var(--spring-glide), rotate var(--spring-glide-duration) var(--d) var(--spring-glide), scale var(--spring-glide-duration) var(--d) var(--spring-glide), opacity 200ms var(--ease-out); }
.fan-card span { font-size: 11px; color: #71717a; }
.fan-card b { font-size: 13px; }
.fan-box[data-state="open"] .fan-card { translate: calc(var(--i) * 28px) 0; rotate: calc(var(--i) * 9deg); }
.fan-box[data-state="pick"] .fan-card { translate: 0 6px; rotate: 0deg; scale: 0.92; opacity: 0.45; transition-delay: 0ms; }
.fan-box[data-state="pick"] .fan-card.is-hero { z-index: 3; translate: 0 -14px; rotate: 0deg; scale: 1.04; opacity: 1; box-shadow: 0 16px 30px -12px rgba(24,24,27,.26); }
.fan-btn { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.fan-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .fan-card { transition: none; } }
```

```js
document.querySelectorAll('.fan-box').forEach((box) => {
  const btn = box.querySelector('.fan-btn');
  const states = ['stack', 'open', 'pick'];
  const labels = { stack: 'Spread the cards', open: 'Pick the middle one', pick: 'Gather into a stack' };
  btn.addEventListener('click', () => {
    const next = states[(states.indexOf(box.dataset.state) + 1) % states.length];
    box.dataset.state = next;
    btn.textContent = labels[next];
  });
});
```

- **Common mistakes**: leaving the pivot at the card center, so it spins open like a messy pinwheel; tilts beyond `35deg` lay the side cards down so their text cannot be read; all cards popping open stiffly in the same millisecond.
- **Reduced motion**: switch straight to the spread or picked position, no fan rotation.
- **Check**: `--action "click:.fan-btn" --action "click:.fan-btn"`. In the frames the five cards spread along an arc one by one around their bottom pivot; on the second click the center card lifts and grows while the others quietly retreat behind.

## Flip card (with sheen)

- **Purpose**: origin and brand. Flips a membership card or collectible voucher to its back to see the card number and verification code; a highlight sweeps across the face mid-flip, giving the physical feel of a hard card turning into the light.
- **Feel**: flip with `glide`; the sheen band sweeps in sync with the flip.
- **How**: the outer layer sets `perspective: 900px`, the inner `.flip-inner` sets `transform-style: preserve-3d`, both faces set `backface-visibility: hidden`, and the back is preset to `rotateY(180deg)`. On click the inner layer turns to `180deg` around the vertical axis (`--spring-glide`); each face carries a `115deg` diagonal white sheen band that sweeps from `translate: -130% 0` to `130% 0` with the flip, catching the light right as the face crosses the midline.
- **Code**:

```html
<div class="flip-scene">
  <button class="flip-card" type="button" data-flipped="false" aria-label="Flip to see the card number on the back">
    <span class="flip-inner">
      <span class="flip-face flip-front">
        <small>Dusk Gallery · collector black card</small>
        <strong>LIN ZHIHUANG</strong>
        <em>Click to flip and see the voucher →</em>
      </span>
      <span class="flip-face flip-back">
        <small>Permanent seat number</small>
        <strong>NO. 2026 · 0418</strong>
        <em>Verified · enter with code</em>
      </span>
    </span>
  </button>
</div>
```

```css
.flip-scene { width: 270px; perspective: 900px; }
.flip-card { display: block; width: 100%; height: 148px; padding: 0; border: 0; background: none; font: inherit; text-align: left; cursor: pointer; transition: scale 100ms var(--ease-out); }
.flip-card:active { scale: 0.97; }
.flip-inner { position: relative; display: block; width: 100%; height: 100%; transform-style: preserve-3d; rotate: y 0deg; transition: rotate var(--spring-glide-duration) var(--spring-glide); }
.flip-card[data-flipped="true"] .flip-inner { rotate: y 180deg; }
.flip-face { position: absolute; inset: 0; padding: 16px 18px; border-radius: 14px; backface-visibility: hidden; overflow: hidden; display: flex; flex-direction: column; justify-content: space-between; box-shadow: 0 12px 26px -12px rgba(24,24,27,.35); }
.flip-front { background: #1f2a24; color: #faf8f1; }
.flip-back { background: #3e5a4b; color: #faf8f1; transform: rotateY(180deg); }
.flip-face small, .flip-face em { font-size: 12px; font-style: normal; opacity: 0.78; }
.flip-face strong { font-size: 17px; letter-spacing: 0.04em; font-variant-numeric: tabular-nums; }
.flip-face::after { content: ""; position: absolute; inset: -20%; pointer-events: none; background: linear-gradient(115deg, transparent 36%, rgba(255,255,255,.36) 50%, transparent 64%); translate: -130% 0; transition: translate var(--spring-glide-duration) var(--spring-glide); }
.flip-card[data-flipped="true"] .flip-face::after { translate: 130% 0; }
@media (prefers-reduced-motion: reduce) { .flip-inner { rotate: none; transition: none; } .flip-face { transition: opacity 150ms var(--ease-out); } .flip-back { transform: none; opacity: 0; } .flip-card[data-flipped="true"] .flip-front { opacity: 0; } .flip-card[data-flipped="true"] .flip-back { opacity: 1; } .flip-face::after { display: none; } }
```

```js
document.querySelectorAll('.flip-card').forEach((card) => {
  card.addEventListener('click', () => {
    card.dataset.flipped = card.dataset.flipped !== 'true';
  });
});
```

- **Common mistakes**: forgetting `backface-visibility: hidden`, so the back text shows mirrored; scaling to `1.3×` during the flip and breaking out of the container; writing the sheen as `infinite` so it flashes all the time.
- **Reduced motion**: no 3D flip or sheen; the two faces switch opacity in place over `150ms`.
- **Check**: `--action "click:.flip-card"`. In the frames the card turns 180 degrees smoothly around the vertical axis, a diagonal white light sweeps across mid-way, and the back text reads correctly when it lands.

## Ring carousel

- **Purpose**: origin and guidance. Five album cards sit on an invisible ring; the front one is largest and brightest; click the one on the right and the whole ring turns along the arc to bring it forward.
- **Feel**: ring rotation and depth scaling use `glide`.
- **How**: place each card by its ring step `d` from the current main card (`-2, -1, 0, 1, 2`): front (`d = 0`) `translate: 0 0; scale: 1; rotateY(0deg); opacity: 1; z-index: 3`; left/right neighbors (`d = ±1`) `translate: ±76px 4px; scale: 0.85; rotateY(∓16deg); opacity: 0.74; z-index: 2`; back row (`d = ±2`) `translate: ±118px 10px; scale: 0.72; rotateY(∓26deg); opacity: 0.32; z-index: 1`. Clicking a side card or "next" updates each card's `data-slot`, and the whole ring changes place in sync with `--spring-glide`.
- **Code**:

```html
<div class="ring-box">
  <div class="ring-stage">
    <div class="ring-card" data-slot="-2"><small>Vol. 1</small><b>Travelers among mountains</b></div>
    <div class="ring-card" data-slot="-1"><small>Vol. 2</small><b>Early spring</b></div>
    <div class="ring-card" data-slot="0"><small>Vol. 3</small><b>Wind in the pines</b></div>
    <div class="ring-card" data-slot="1"><small>Vol. 4</small><b>Dwelling in the mountains</b></div>
    <div class="ring-card" data-slot="2"><small>Vol. 5</small><b>Autumn colors</b></div>
  </div>
  <button class="ring-next" type="button">Turn to the card on the right</button>
</div>
```

```css
.ring-box { width: 296px; }
.ring-stage { position: relative; height: 146px; margin-bottom: 12px; display: grid; place-items: center; perspective: 800px; overflow: hidden; }
.ring-card { position: absolute; width: 116px; height: 128px; padding: 12px; border: 1px solid #d4d4d8; border-radius: 12px; background: #fff; box-shadow: 0 10px 22px -12px rgba(24,24,27,.22); display: flex; flex-direction: column; justify-content: space-between; transition: translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide), transform var(--spring-glide-duration) var(--spring-glide), opacity 220ms var(--ease-out); }
.ring-card small { font-size: 11px; color: #71717a; }
.ring-card[data-slot="0"] { z-index: 3; translate: 0 0; scale: 1; transform: rotateY(0deg); opacity: 1; border-color: #18181b; }
.ring-card[data-slot="1"] { z-index: 2; translate: 76px 4px; scale: 0.85; transform: rotateY(-16deg); opacity: 0.74; }
.ring-card[data-slot="-1"] { z-index: 2; translate: -76px 4px; scale: 0.85; transform: rotateY(16deg); opacity: 0.74; }
.ring-card[data-slot="2"] { z-index: 1; translate: 118px 10px; scale: 0.72; transform: rotateY(-26deg); opacity: 0.32; }
.ring-card[data-slot="-2"] { z-index: 1; translate: -118px 10px; scale: 0.72; transform: rotateY(26deg); opacity: 0.32; }
.ring-next { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ring-next:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ring-card { transform: none !important; transition: none; } }
```

```js
document.querySelectorAll('.ring-box').forEach((box) => {
  const cards = [...box.querySelectorAll('.ring-card')];
  const order = ['-2', '-1', '0', '1', '2'];
  box.querySelector('.ring-next').addEventListener('click', () => {
    cards.forEach((c) => {
      const idx = order.indexOf(c.dataset.slot);
      c.dataset.slot = order[(idx + 4) % 5];
    });
  });
});
```

- **Common mistakes**: all cards equally large and bright, so you cannot tell which is in front; a card wrapping from the right to the back left cuts across the center and blocks the hero; auto-spinning every 2 seconds.
- **Reduced motion**: drop the `rotateY` and translate transitions; clicking switches the cards in each slot directly.
- **Check**: `--action "click:.ring-next"`. In the frames the right neighbor grows smoothly into the center, the former main card steps back to the left, and the back row's layering transitions naturally.

## Scroll stacking

- **Purpose**: guidance and origin. When scrolling down, cards already read stick at the top and shrink back slightly, and the next card slides up from below to cover them.
- **Feel**: wired directly to container scroll, or `glide` when advancing by step.
- **How**: each card in the container is `position: sticky; top: 8px`. When card `k + 1` slides up and covers card `k`, the covered card shrinks to `0.94` (the one before it to `0.89`), leaves a `10px` top edge showing above, and drops to `0.78` opacity, giving clear depth. Whether by real scroll or click stepping, scrolling back lowers the upper card and restores the card below to `scale: 1` the same way.
- **Code**:

```html
<div class="stack-scroll" data-step="0">
  <div class="stack-viewport">
    <article class="stack-sheet sheet-0"><small>Chapter 1 · choosing clay</small><strong>Raw purple-gold clay</strong></article>
    <article class="stack-sheet sheet-1"><small>Chapter 2 · throwing</small><strong>Trim the wet foot to three millimeters</strong></article>
    <article class="stack-sheet sheet-2"><small>Chapter 3 · firing</small><strong>Reduction flame at 1,280 degrees</strong></article>
  </div>
  <button class="stack-advance" type="button">Scroll down one chapter</button>
</div>
```

```css
.stack-scroll { width: 280px; }
.stack-viewport { position: relative; height: 142px; margin-bottom: 12px; padding: 10px; border: 1px solid #e4e4e7; border-radius: 12px; background: #f4f4f5; overflow: hidden; }
.stack-sheet { position: absolute; inset: 12px 12px 16px 12px; padding: 14px 16px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; box-shadow: 0 -4px 16px -6px rgba(24,24,27,.12); display: flex; flex-direction: column; justify-content: space-between; transform-origin: top center; transition: translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide), opacity 220ms var(--ease-out); }
.stack-sheet small { font-size: 12px; color: #71717a; }
.sheet-0 { z-index: 1; translate: 0 0; scale: 1; }
.sheet-1 { z-index: 2; translate: 0 130px; scale: 1; }
.sheet-2 { z-index: 3; translate: 0 130px; scale: 1; }
.stack-scroll[data-step="1"] .sheet-0 { translate: 0 -4px; scale: 0.94; opacity: 0.78; }
.stack-scroll[data-step="1"] .sheet-1 { translate: 0 8px; scale: 1; }
.stack-scroll[data-step="2"] .sheet-0 { translate: 0 -8px; scale: 0.89; opacity: 0.54; }
.stack-scroll[data-step="2"] .sheet-1 { translate: 0 0; scale: 0.94; opacity: 0.78; }
.stack-scroll[data-step="2"] .sheet-2 { translate: 0 10px; scale: 1; }
.stack-advance { padding: 7px 14px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.stack-advance:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .stack-sheet { transition: none; } }
```

```js
document.querySelectorAll('.stack-scroll').forEach((box) => {
  box.querySelector('.stack-advance').addEventListener('click', () => {
    box.dataset.step = String((Number(box.dataset.step) + 1) % 3);
  });
});
```

- **Common mistakes**: the old card sticks without shrinking or dimming at all, so the edges of two white cards blur together; seven or eight layers pile up at the top and take half the screen.
- **Reduced motion**: cards go straight into place when switching chapters, no slide-up or recede-scale transition.
- **Check**: `--action "click:.stack-advance" --action "click:.stack-advance"`. In the frames the new card slides up from the bottom to cover the old one, which shrinks to 0.94 in sync and shows a clear top edge.

## Card expands into full page

- **Purpose**: origin. Click an article card in a list and its frame expands directly into a reading page filling the container, the image growing into the page's lead image, with no page jump and no white flash; clicking back folds the reading page and reveals the list.
- **Feel**: expand with `glide`; the article body fades in `60ms` later with `200ms --ease-out`; folding back uses `260ms --ease-exit`.
- **How**: the clicked card stays the same visual container (or a shared layer in the same place); its frame expands from the card slot to full width, corner radius and shadow transitioning in sync, while sibling cards not clicked shift down `12px` and fade out; once expanded, the page's back button and body paragraphs appear. On back, the reading page sinks `8px`, shrinks to `0.94` and fades out, and sibling cards return to place.
- **Code**:

```html
<div class="card-full" data-open="false">
  <div class="cf-list">
    <button class="cf-item is-target" type="button">
      <span class="cf-thumb"></span>
      <span class="cf-meta"><b>Hare's fur crystals in Song dynasty tea bowls</b><small>Objects · 4 min read</small></span>
    </button>
    <div class="cf-item is-sibling">
      <span class="cf-thumb alt"></span>
      <span class="cf-meta"><b>Notes on wood-ash glaze ratios</b><small>Kiln notes · 6 min read</small></span>
    </div>
  </div>
  <article class="cf-page" aria-hidden="true">
    <div class="cf-hero"><button class="cf-back" type="button">← Back to list</button></div>
    <div class="cf-body">
      <strong>Hare's fur crystals in Song dynasty tea bowls</strong>
      <p>High-iron clay grows fine crystals in a 1,300-degree reduction atmosphere; the cooling rate decides the length of the streaks and their silver-blue sheen.</p>
    </div>
  </article>
</div>
```

```css
.card-full { position: relative; width: 296px; height: 186px; padding: 12px; border: 1px solid #e4e4e7; border-radius: 14px; background: #faf8f1; overflow: hidden; }
.cf-list { display: grid; gap: 10px; }
.cf-item { display: flex; align-items: center; gap: 12px; width: 100%; padding: 10px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fff; font: inherit; text-align: left; cursor: pointer; transition: scale 100ms var(--ease-out), translate 220ms var(--ease-out), opacity 180ms var(--ease-out); }
.cf-item.is-target:active { scale: 0.98; }
.cf-thumb { width: 48px; height: 48px; border-radius: 7px; background: linear-gradient(135deg, #3e5a4b, #1f2a24); flex-shrink: 0; }
.cf-thumb.alt { background: linear-gradient(135deg, #78716c, #44403c); }
.cf-meta { display: grid; gap: 2px; }
.cf-meta b { font-size: 13.5px; }
.cf-meta small { font-size: 11.5px; color: #71717a; }
.cf-page { position: absolute; inset: 0; background: #fff; opacity: 0; pointer-events: none; }
.cf-hero { height: 74px; padding: 10px 12px; background: linear-gradient(135deg, #3e5a4b, #1f2a24); display: flex; align-items: flex-start; }
.cf-back { padding: 5px 10px; border: 0; border-radius: 999px; background: rgba(250,248,241,.92); color: #1f2a24; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.cf-back:active { scale: 0.95; }
.cf-body { padding: 12px 14px; }
.cf-body p { margin: 4px 0 0; font-size: 12.5px; color: #52525b; line-height: 1.5; }
.card-full[data-open="true"] .is-sibling { translate: 0 14px; opacity: 0; }
.card-full[data-open="true"] .is-target { opacity: 0; }
.card-full[data-open="true"] .cf-page { opacity: 1; pointer-events: auto; }
@media (prefers-reduced-motion: reduce) { .cf-item { translate: 0 0 !important; transition: opacity 120ms var(--ease-out); } }
```

```js
import { enter, exit, flip } from "./motion-kit.js";

document.querySelectorAll('.card-full').forEach((box) => {
  const target = box.querySelector('.is-target');
  const page = box.querySelector('.cf-page');
  const body = box.querySelector('.cf-body');
  target.addEventListener('click', () => {
    box.dataset.open = 'true';
    page.hidden = false;
    page.setAttribute('aria-hidden', 'false');
    flip(page, target, { feel: 'glide' });
    enter(body, { from: 'up', distance: 8, feel: 'out', delay: 60 });
  });
  box.querySelector('.cf-back').addEventListener('click', async () => {
    await exit(page, { to: 'down', distance: 8, scale: 0.94 });
    box.dataset.open = 'false';
    page.hidden = false;
    page.setAttribute('aria-hidden', 'true');
  });
});
```

- **Common mistakes**: whichever card is clicked, the reading page pops out of `scale(0)` in the screen center; after going back the whole list replays its entrance animation.
- **Reduced motion**: no scaling or translation; the list and the full-page reading layer swap opacity over `120ms`.
- **Check**: `--action "click:.cf-item.is-target" --action "click:.cf-back"`. In the frames the first card stretches to both edges into a reading page, the second card gives way downward, and the body appears right after the page header; after back the reading page sinks, shrinks and fades out, and both cards return to place.

## Card hover tilt and sheen

- **Purpose**: brand and feedback. When the pointer passes over a single exhibit or commemorative card, the face tilts slightly toward the pointer while a soft light travels across the surface along the tilt.
- **Feel**: hover tilt and sheen movement with `180ms --ease-out`; straightening on leave with `glide`; press with `100ms --ease-out`.
- **How**: combine the slight tilt and surface sheen on one physical card: `perspective: 800px`, max tilt strictly within `±3.5deg` (hover default `--rx: 3deg; --ry: -3deg`, computed live from the pointer), with `--gx` and `--gy` controlling the position of the radial soft light on the surface. Shrink to `0.985` on press. Not for multi-line text cards or dense lists; touch devices (`hover: none`) turn off tilt and sheen automatically.
- **Code**:

```html
<button class="sheen-tilt" type="button">
  <span class="sheen-tag">Annual collection · 019</span>
  <strong>Poolside dusk, original sketch</strong>
  <span class="sheen-sub">Oil on linen · 60 × 80 cm</span>
</button>
```

```css
.sheen-tilt { position: relative; display: grid; gap: 6px; width: 270px; padding: 16px 18px; text-align: left; border: 1px solid #3c4840; border-radius: 14px; background: linear-gradient(145deg, #22302a, #18221e); color: #faf8f1; font: inherit; cursor: pointer; overflow: hidden; transform: perspective(800px) rotateX(var(--rx, 0deg)) rotateY(var(--ry, 0deg)); scale: 1; transition: transform var(--spring-glide-duration) var(--spring-glide), box-shadow 200ms var(--ease-out), scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.sheen-tilt::before { content: ""; position: absolute; inset: 0; pointer-events: none; opacity: 0; background: radial-gradient(180px circle at var(--gx, 72%) var(--gy, 28%), rgba(250,248,241,.22), transparent 72%); transition: opacity 180ms var(--ease-out); }
.sheen-tilt:hover { --rx: 3deg; --ry: -3deg; border-color: #5f7f6c; box-shadow: 0 14px 28px -12px rgba(24,34,30,.45); transition: transform 180ms var(--ease-out), box-shadow 180ms var(--ease-out), scale 100ms var(--ease-out), border-color 180ms var(--ease-out); }
.sheen-tilt:hover::before { opacity: 1; }
.sheen-tilt:active { scale: 0.985; }
.sheen-tag { font-size: 11.5px; color: #a3b1a8; letter-spacing: 0.04em; }
.sheen-sub { font-size: 12.5px; color: #c9d3c8; }
@media (hover: none), (prefers-reduced-motion: reduce) { .sheen-tilt, .sheen-tilt:hover, .sheen-tilt:active { transform: none; scale: 1; transition: none; } .sheen-tilt::before { display: none; } }
```

```js
document.querySelectorAll('.sheen-tilt').forEach((card) => {
  card.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch') return;
    const r = card.getBoundingClientRect();
    const px = (e.clientX - r.left) / r.width;
    const py = (e.clientY - r.top) / r.height;
    card.style.setProperty('--rx', `${((0.5 - py) * 7).toFixed(2)}deg`);
    card.style.setProperty('--ry', `${((px - 0.5) * 7).toFixed(2)}deg`);
    card.style.setProperty('--gx', `${Math.round((1 - px) * 100)}%`);
    card.style.setProperty('--gy', `${Math.round((1 - py) * 100)}%`);
  });
  card.addEventListener('pointerleave', () => {
    card.style.setProperty('--rx', '0deg');
    card.style.setProperty('--ry', '0deg');
  });
});
```

- **Common mistakes**: tilts above `15deg` distort and blur the text; the reflection layer not moving with the tilt, or a glaring pure white blotch; tilt added to a row of six ordinary settings cards.
- **Reduced motion**: turn off the 3D perspective rotation and radial sheen; hover keeps only a brighter border.
- **Check**: `--action "hover:.sheen-tilt" --action "unhover" --action "click:.sheen-tilt"`. In the frames the card tilts 3 degrees on hover with a soft surface light, straightens smoothly on leave, and responds to click with a crisp press.

## Accordion horizontal cards

- **Purpose**: origin and guidance. Keeps spatial cues for 3–4 options in one gallery row: the clicked card stretches horizontally into the main stage showing details, while neighbors narrow into slim strips that keep their number and title.
- **When to use / when not**: for desktop plan comparisons, spatial exhibit series or core feature previews (3–5 items); never add an auto-rotation timer that switches away a card the user is reading; on narrow phone screens switch to vertical folding or a standard card list.
- **Feel and values**: the layout morph of the selected item and neighbors uses `measure()` + `flip(..., { feel: "glide" })` (or `grid-template-columns` with `glide`); description text in the expanded item fades in `60ms` later with `enter()` from `6px` below.
- **How**: switch proportions with CSS Grid `grid-template-columns` (e.g. `2.6fr 0.8fr 0.8fr` with item 1 active); on click or keyboard Enter call `measure()` on each card first, then after changing `data-active` call `flip()` on all to smoothly interpolate position and width.
- **Code**:

```html
<div class="squeeze-deck" data-active="0">
  <button class="sq-panel" type="button" data-idx="0" aria-expanded="true">
    <b>01 · Snap</b>
    <span class="sq-desc">229ms crisp landing, for toggles, sliders and small controls</span>
  </button>
  <button class="sq-panel" type="button" data-idx="1" aria-expanded="false">
    <b>02 · Glide</b>
    <span class="sq-desc">497ms critically damped with no overshoot, for drawers and panels</span>
  </button>
  <button class="sq-panel" type="button" data-idx="2" aria-expanded="false">
    <b>03 · Flow</b>
    <span class="sq-desc">592ms unhurried stretch, for cross-view switches and first-screen heroes</span>
  </button>
</div>
```

```css
.squeeze-deck { width: 290px; display: grid; grid-template-columns: 2.4fr 0.9fr 0.9fr; gap: 6px; height: 118px; }
.squeeze-deck[data-active="1"] { grid-template-columns: 0.9fr 2.4fr 0.9fr; }
.squeeze-deck[data-active="2"] { grid-template-columns: 0.9fr 0.9fr 2.4fr; }
.sq-panel { padding: 12px 10px; border: 1px solid #d4d4d8; border-radius: 10px; background: #faf8f1; color: #18181b; font: inherit; text-align: left; cursor: pointer; overflow: hidden; display: flex; flex-direction: column; justify-content: space-between; transition: background-color 180ms var(--ease-out), color 180ms var(--ease-out); }
.sq-panel[aria-expanded="true"] { background: #22302a; color: #faf8f1; border-color: #22302a; }
.sq-panel b { font-size: 12.5px; white-space: nowrap; }
.sq-desc { font-size: 11.5px; color: #c9d3c8; display: none; line-height: 1.4; }
.sq-panel[aria-expanded="true"] .sq-desc { display: block; }
```

```js
import { measure, flip, enter } from "./motion-kit.js";

document.querySelectorAll('.squeeze-deck').forEach((deck) => {
  const panels = [...deck.querySelectorAll('.sq-panel')];
  panels.forEach((panel) => {
    panel.addEventListener('click', () => {
      const idx = panel.dataset.idx;
      if (deck.dataset.active === idx) return;
      const snaps = panels.map((p) => measure(p));
      deck.dataset.active = idx;
      panels.forEach((p, i) => {
        const active = p.dataset.idx === idx;
        p.setAttribute('aria-expanded', String(active));
        flip(p, snaps[i], { feel: 'glide' });
        if (active) enter(p.querySelector('.sq-desc'), { from: 'up', distance: 6, feel: 'out', delay: 60 });
      });
    });
  });
});
```

- **Common mistakes**: compressed cards so narrow even the title is cut off, so users have no idea what clicking them reveals; a mere passing `:hover` pops them open violently and the whole screen shakes.
- **Reduced motion**: `flip()` degrades automatically to an in-place opacity transition; card widths switch directly.
- **Check**: `--action "click:.sq-panel[data-idx='1']"`. In the frames the 2nd card widens smoothly to both sides and turns dark green, the 1st card narrows back to the left in sync, and the description appears softly after expansion.
