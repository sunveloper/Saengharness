# Gamification and motivation motion

Main entry: [patterns.md](patterns.md).

## Contents

- [When to use / when not to](#when-to-use--when-not-to)
- [Streaks](#streaks)
- [Achievement unlock](#achievement-unlock)
- [Progress milestones](#progress-milestones)
- [Success celebration](#success-celebration)

## When to use / when not to

- **When to use**: daily check-in completion in learning, fitness, reading or creative tools, lighting up stage achievement badges, multi-node progress bars crossing milestones, and the single celebration when a core goal is completed.
- **When not to**: never use confetti or bouncing badges on serious financial transactions, medical records, enterprise approval back offices or error warning pages; never put a check-in flame, a flipping badge and full-screen confetti on one screen at once; each highlight goes only to the one thing truly achieved right now.

## Streaks

- **Purpose**: feedback and brand. When today's check-in is clicked, the flame icon lights from dim to warm orange and leaps up once, the streak count beside it adds one through a wheel slot, and today's dot gets a check.
- **Feel**: flame lighting leap with `pop`; day count wheel flip and today's check lighting with `snap`.
- **How**: lock the day count area with `font-variant-numeric: tabular-nums`, the old number sliding out up `-100%` and the new one rising from `+100%` below; the flame SVG springs from `scale(0.88)` to `scale(1.18, 0.92)`, then `scale(0.96, 1.06)`, back to `1`, bouncing only once and then still; no infinite bounce loop.
- **Code**:

```html
<div class="streak-card" data-checked="false">
  <div class="sk-main">
    <span class="sk-flame" aria-hidden="true">
      <svg viewBox="0 0 24 24"><path d="M12.5 2.5c.6 3.4-1.8 5.2-1.8 7.8 0 1.4 1 2.4 2.3 2.4 1.6 0 2.5-1.3 2.7-2.9 2.4 1.8 3.8 4.2 3.8 6.9 0 4.1-3.3 7.3-7.5 7.3S4.5 20.8 4.5 16.7c0-3.9 2.6-6.8 5.3-9.2.2 1.4 1 2.2 1.8 2.2.8 0 1.3-.8.9-7.2Z"/></svg>
    </span>
    <div class="sk-copy">
      <div class="sk-count"><span class="sk-roll"><b class="from">14</b><b class="to">15</b></span>-day sketching streak</div>
      <small>Today's goal: finish 1 sketch</small>
    </div>
    <button class="sk-btn" type="button">Check in today</button>
  </div>
</div>
```

```css
.streak-card { width: 300px; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; font-variant-numeric: tabular-nums; }
.sk-main { display: flex; align-items: center; gap: 10px; }
.sk-flame { width: 34px; height: 34px; border-radius: 10px; background: #f4f4f5; color: #a1a1aa; display: grid; place-items: center; transition: background-color 200ms var(--ease-out), color 200ms var(--ease-out); }
.sk-flame svg { width: 20px; height: 20px; fill: currentColor; }
.streak-card[data-checked="true"] .sk-flame { background: #ffedd5; color: #ea580c; }
.sk-copy { flex: 1; display: grid; gap: 2px; }
.sk-count { font-weight: 600; font-size: 14px; display: flex; align-items: center; gap: 4px; }
.sk-roll { position: relative; display: inline-block; width: 1.3em; height: 20px; overflow: hidden; }
.sk-roll b { position: absolute; left: 0; top: 0; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.sk-roll .to { translate: 0 100%; opacity: 0; }
.streak-card[data-checked="true"] .sk-roll .from { translate: 0 -100%; opacity: 0; }
.streak-card[data-checked="true"] .sk-roll .to { translate: 0 0; opacity: 1; }
.sk-copy small { font-size: 11.5px; color: #71717a; }
.sk-btn { padding: 7px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 180ms var(--ease-out); }
.sk-btn:active { scale: 0.96; }
.streak-card[data-checked="true"] .sk-btn { background: #3e5a4b; }
@media (prefers-reduced-motion: reduce) { .sk-roll b { transition: none; } }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.streak-card').forEach((card) => {
  const flame = card.querySelector('.sk-flame svg');
  const btn = card.querySelector('.sk-btn');
  btn.addEventListener('click', () => {
    const next = card.dataset.checked !== 'true';
    card.dataset.checked = next;
    btn.textContent = next ? '✓ Checked in' : 'Check in today';
    if (!next) return;
    play(flame, [
      { transform: 'scale(0.85)' },
      { transform: 'scale(1.22, 0.9)', offset: 0.38 },
      { transform: 'scale(0.95, 1.06)', offset: 0.72 },
      { transform: 'scale(1)' },
    ], { feel: 'pop' });
  });
});
```

- **Common mistakes**: after lighting, the flame gets `infinite` and bounces in the list forever; the incrementing number without `tabular-nums` pushes the following word back and forth.
- **Reduced motion**: the flame switches straight to warm orange and the count straight to `15`, no elastic scale or wheel roll.
- **Check**: `--action "click:.sk-btn"`. In the frames the flame turns warm orange and bounces lightly once, `14` slides out upward and `15` follows from the bottom.

## Achievement unlock

- **Purpose**: brand and feedback. A dim embossed badge not yet unlocked flips around its vertical axis and lights up when the condition is met, a diagonal highlight sweeping across its metal surface in sync, and the unlock inscription below appearing right after.
- **Feel**: badge flip and lighting with `glide`; a slight bounce on landing with `pop`; the inscription following with `enter` (`out`).
- **How**: the badge defaults to a low-saturation dim state (`opacity: 0.55; filter: saturate(0)`). On unlock, the badge flips with `play()` from `rotateY(-90deg) scale(0.92)` to `rotateY(0deg) scale(1)`, switching to warm gold and teal; meanwhile the surface `.badge-sheen` diagonal highlight sweeps from `-130%` to `130%` (once only), and the description floats up from `6px` below `80ms` later.
- **Code**:

```html
<div class="badge-unlock" data-unlocked="false">
  <div class="bu-stage">
    <div class="bu-medal">
      <span class="bu-sheen" aria-hidden="true"></span>
      <span class="bu-icon">✦</span>
    </div>
    <div class="bu-meta">
      <strong class="bu-title">Keeper of a thousand frames</strong>
      <span class="bu-sub">Locked · complete 10 frame-by-frame motion reviews</span>
    </div>
  </div>
  <button class="bu-btn" type="button">Unlock achievement badge</button>
</div>
```

```css
.badge-unlock { width: 300px; }
.bu-stage { display: flex; align-items: center; gap: 12px; margin-bottom: 10px; padding: 12px 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; perspective: 600px; }
.bu-medal { position: relative; width: 46px; height: 46px; border-radius: 12px; background: #e4e4e7; color: #71717a; display: grid; place-items: center; font-size: 20px; overflow: hidden; flex-shrink: 0; transition: background-color 220ms var(--ease-out), color 220ms var(--ease-out), box-shadow 220ms var(--ease-out); }
.badge-unlock[data-unlocked="true"] .bu-medal { background: linear-gradient(135deg, #3e5a4b, #1f2a24); color: #e5c158; box-shadow: 0 8px 18px -6px rgba(62,90,75,.45); }
.bu-sheen { position: absolute; inset: -20%; background: linear-gradient(115deg, transparent 35%, rgba(255,255,255,.65) 50%, transparent 65%); translate: -130% 0; pointer-events: none; }
.badge-unlock[data-unlocked="true"] .bu-sheen { translate: 130% 0; transition: translate 520ms cubic-bezier(.22, 1, .36, 1); }
.bu-meta { display: grid; gap: 2px; }
.bu-title { font-size: 13.5px; }
.bu-sub { font-size: 11.5px; color: #71717a; }
.bu-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.bu-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .bu-sheen { display: none; } }
```

```js
import { enter, play } from "./motion-kit.js";

document.querySelectorAll('.badge-unlock').forEach((box) => {
  const medal = box.querySelector('.bu-medal');
  const sub = box.querySelector('.bu-sub');
  box.querySelector('.bu-btn').addEventListener('click', () => {
    const next = box.dataset.unlocked !== 'true';
    box.dataset.unlocked = next;
    sub.textContent = next ? 'Unlocked · every card passed real browser testing' : 'Locked · complete 10 frame-by-frame motion reviews';
    if (!next) return;
    play(medal, [
      { transform: 'rotateY(-90deg) scale(0.92)' },
      { transform: 'rotateY(12deg) scale(1.06)', offset: 0.65 },
      { transform: 'rotateY(0deg) scale(1)' },
    ], { feel: 'glide' });
    enter(sub, { from: 'up', distance: 5, feel: 'out', delay: 70 });
  });
});
```

- **Common mistakes**: the badge flies out of `scale(0)` spinning 720 degrees; the highlight after unlock written as `infinite`, sweeping endlessly.
- **Reduced motion**: the badge switches straight to the lit colors and updates the unlock text, no 3D flip or sheen.
- **Check**: `--action "click:.bu-btn"`. In the frames the dim badge flips around its vertical axis and lights up as a teal and gold star, the diagonal highlight sweeps once and then rests.

## Progress milestones

- **Purpose**: origin and feedback. As the progress bar flows left to right through stage nodes, nodes do not all light up at once; each node bounces lightly and lights up only at the moment the progress front reaches it.
- **Feel**: bar advance with `glide`; node light bounce when passed with `pop`.
- **How**: the track's bottom layer is `.ms-fill` (`transform-origin: left center`, transitioned with `scale: var(--p) 1`). When progress pushes from `25%` to `100%`, at the times the front reaches each node (e.g. passing node 2 at `120ms`, reaching node 3 at `280ms`), set the node's `data-hit="true"` in turn and call `play(node, [{ scale: '1' }, { scale: '1.22' }, { scale: '1' }], { feel: 'pop', delay })`.
- **Code**:

```html
<div class="milestone-bar" data-stage="1" style="--p:0.15">
  <div class="ms-track-wrap">
    <div class="ms-track"><span class="ms-fill"></span></div>
    <span class="ms-node is-hit" style="left:15%">1</span>
    <span class="ms-node n2" style="left:55%">2</span>
    <span class="ms-node n3" style="left:92%">✓</span>
  </div>
  <button class="ms-btn" type="button">Advance past the milestone</button>
</div>
```

```css
.milestone-bar { width: 300px; }
.ms-track-wrap { position: relative; height: 34px; margin-bottom: 10px; display: flex; align-items: center; }
.ms-track { width: 100%; height: 6px; border-radius: 99px; background: #e4e4e7; overflow: hidden; }
.ms-fill { display: block; width: 100%; height: 100%; background: #3e5a4b; transform-origin: left center; scale: var(--p, 0.15) 1; transition: scale var(--spring-glide-duration) var(--spring-glide); }
.ms-node { position: absolute; width: 24px; height: 24px; margin-left: -12px; border: 2px solid #d4d4d8; border-radius: 50%; background: #fff; color: #71717a; font-size: 11px; font-weight: 600; display: grid; place-items: center; transition: background-color 160ms var(--ease-out), border-color 160ms var(--ease-out), color 160ms var(--ease-out); }
.ms-node.is-hit { background: #3e5a4b; border-color: #3e5a4b; color: #fff; }
.ms-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ms-btn:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ms-fill { transition: none; } }
```

```js
import { play } from "./motion-kit.js";

document.querySelectorAll('.milestone-bar').forEach((bar) => {
  const n2 = bar.querySelector('.n2'), n3 = bar.querySelector('.n3');
  bar.querySelector('.ms-btn').addEventListener('click', () => {
    const full = bar.dataset.stage !== '3';
    bar.dataset.stage = full ? '3' : '1';
    bar.style.setProperty('--p', full ? '1' : '0.15');
    if (!full) {
      n2.classList.remove('is-hit');
      n3.classList.remove('is-hit');
      return;
    }
    setTimeout(() => {
      n2.classList.add('is-hit');
      play(n2, [{ scale: '1' }, { scale: '1.22', offset: 0.45 }, { scale: '1' }], { feel: 'pop' });
    }, 110);
    setTimeout(() => {
      n3.classList.add('is-hit');
      play(n3, [{ scale: '1' }, { scale: '1.24', offset: 0.45 }, { scale: '1' }], { feel: 'pop' });
    }, 240);
  });
});
```

- **Common mistakes**: the bar has only just started its first frame while the end circle at the far right turns green and bounces at 0 ms; transitioning the bar with `width`, re-laying out every frame.
- **Reduced motion**: the bar and node lit states sync straight into place, no node bounce.
- **Check**: `--action "click:.ms-btn"`. In the frames the green bar advances left to right, node 2 bounces lightly and turns green as the front passes the middle, and the end check node bounces and lights up right as it reaches the right end.

## Success celebration

- **Purpose**: brand and feedback. On finishing a whole course, an annual goal or a first release, a small handful of low-saturation paper pieces is tossed lightly from above the completion card, falling with rotation and air drag and gone within two seconds.
- **Feel**: the center completion mark with `pop`; confetti tossed up with initial velocity then falling under gravity, total strictly within `900–1400ms` (fully landed and cleared within 2 seconds).
- **How**: keep three red lines strictly: "**once, few, landed within two seconds**":
  1. **Once**: trigger only once, on the action the user achieved; never spray in a loop.
  2. **Few**: at most `10–12` pieces, in 3 colors (warm paper / teal / dark gold) that suit the product's main color, never glaring saturated pure red or green.
  3. **Landed within two seconds**: each piece is tossed up from the launch point with Web Animations, then accelerates down and fades out (`duration <= 1200ms`), staying at `opacity: 0` afterwards, completely clean.
- **Code**:

```html
<div class="confetti-card" data-done="false">
  <div class="cf-stage">
    <div class="cf-burst" aria-hidden="true"></div>
    <span class="cf-badge">✓</span>
    <strong>The first album has been fully proofread</strong>
    <small>Once · 12 pieces · cleared within 1.1 seconds</small>
  </div>
  <button class="cf-trigger" type="button">Finish and celebrate once</button>
</div>
```

```css
.confetti-card { width: 300px; }
.cf-stage { position: relative; height: 132px; margin-bottom: 10px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #faf8f1; overflow: hidden; display: grid; justify-items: center; align-content: center; gap: 4px; text-align: center; }
.cf-burst { position: absolute; left: 50%; top: 44%; width: 0; height: 0; pointer-events: none; }
.cf-piece { position: absolute; width: 7px; height: 4px; border-radius: 1.5px; opacity: 0; }
.cf-badge { width: 32px; height: 32px; border-radius: 50%; background: #3e5a4b; color: #fff; font-weight: 700; display: grid; place-items: center; }
.cf-stage strong { font-size: 13.5px; color: #1f2a24; }
.cf-stage small { font-size: 11px; color: #71717a; }
.cf-trigger { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.cf-trigger:active { scale: 0.96; }
```

```js
import { play, reduced } from "./motion-kit.js";

document.querySelectorAll('.confetti-card').forEach((card) => {
  const burst = card.querySelector('.cf-burst');
  const badge = card.querySelector('.cf-badge');
  const COLORS = ['#3e5a4b', '#c8a97e', '#d65f55', '#5f7f6c'];
  const PIECES = [
    [-64, -42, 48, -140], [-46, -54, 42, 110], [-28, -48, 52, -90],
    [-12, -58, 38, 160], [12, -56, 44, -120], [28, -50, 50, 140],
    [46, -52, 40, -160], [64, -40, 46, 120], [-52, -28, 56, 85],
    [-20, -34, 54, -75], [22, -36, 52, 95], [54, -26, 58, -110],
  ];
  const els = PIECES.map((_, i) => {
    const s = document.createElement('i');
    s.className = 'cf-piece';
    s.style.background = COLORS[i % COLORS.length];
    burst.appendChild(s);
    return s;
  });

  card.querySelector('.cf-trigger').addEventListener('click', () => {
    card.dataset.done = 'true';
    if (reduced()) return;
    play(badge, [{ scale: '0.88' }, { scale: '1.16', offset: 0.45 }, { scale: '1' }], { feel: 'pop' });
    els.forEach((el, i) => {
      const [dx, peakY, endY, rot] = PIECES[i];
      el.animate([
        { opacity: 1, transform: 'translate(0, 0) rotate(0deg)' },
        { opacity: 1, transform: `translate(${dx * 0.65}px, ${peakY}px) rotate(${rot * 0.5}deg)`, offset: 0.36 },
        { opacity: 0, transform: `translate(${dx}px, ${endY}px) rotate(${rot}deg)` },
      ], { duration: 1050 + (i % 3) * 80, easing: 'cubic-bezier(.22, .75, .36, 1)', fill: 'forwards' });
    });
  });
});
```

- **Common mistakes**: two hundred fluorescent pieces raining across the screen for 5 seconds, covering the buttons and copy below; fireworks for saving any ordinary setting.
- **Reduced motion**: no confetti; show the completion check and confirmation copy directly.
- **Check**: `--action "click:.cf-trigger"`, with `--timeline 1300@.confetti-card` for the frame sheet. The center green badge bounces once, and 12 low-saturation pieces are tossed up to both sides and drift down softly, all gone within about 1.1 seconds.
