# Form, onboarding and flow motion

Main entry: [patterns.md](patterns.md).

## Contents

- [When to use / when not to](#when-to-use--when-not-to)
- [Multi-step form](#multi-step-form)
- [Onboarding](#onboarding)
- [Permission request](#permission-request)
- [Submit success](#submit-success)

## When to use / when not to

- **When to use**: step-by-step sign-up and checkout wizards, 2–3 screen feature onboarding on first launch, primers explaining sensitive permissions such as camera, microphone or notifications, and the moment the final submit button morphs into a confirmation receipt.
- **When not to**: ordinary login or search forms with only two or three inputs are not split into steps; never add multi-screen onboarding forced on every app open; frequent "save draft" or inline table edits get only a short check-mark feedback, no whole-panel morph.

## Multi-step form

- **Purpose**: origin and guidance. On "Next" the new step slides in from the right and the old one retreats left (reversed on "Back"), while the card frame height transitions smoothly to what the new step needs, without abruptly pushing the bottom buttons.
- **Feel**: frame height change and step content slide both use `glide`.
- **How**: before switching steps record the current card size with `measure(card)`, then after updating the step DOM call `flip(card, first, { feel: 'glide' })` (or transition the container height) so the frame stretches smoothly; the new step pane calls `enter(pane, { from: dir > 0 ? 'left' : 'right', distance: 16, feel: 'glide' })` by forward/back direction.
- **Code**:

```html
<div class="step-form" data-step="1">
  <div class="sf-card">
    <div class="sf-head"><span>Step <b class="sf-num">1 / 2</b></span><span class="sf-title">Basic item info</span></div>
    <div class="sf-body">
      <div class="sf-pane is-1">
        <div class="sf-field">Name: Mist celadon ewer · 480ml</div>
      </div>
      <div class="sf-pane is-2" hidden>
        <div class="sf-field">Kiln: celadon, reduction flame</div>
        <div class="sf-field">Packaging: paulownia gift box and certificate</div>
      </div>
    </div>
    <div class="sf-foot">
      <button class="sf-prev" type="button">← Back</button>
      <button class="sf-next" type="button">Next →</button>
    </div>
  </div>
</div>
```

```css
.step-form { width: 300px; font-variant-numeric: tabular-nums; }
.sf-card { padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; overflow: hidden; }
.sf-head { display: flex; justify-content: space-between; margin-bottom: 10px; font-size: 12px; color: #71717a; }
.sf-title { font-weight: 600; color: #18181b; }
.sf-pane { display: grid; gap: 8px; }
.sf-pane[hidden] { display: none; }
.sf-field { padding: 8px 10px; border: 1px solid #e4e4e7; border-radius: 8px; background: #fafafa; font-size: 12.5px; }
.sf-foot { display: flex; justify-content: space-between; margin-top: 12px; }
.sf-prev, .sf-next { padding: 6px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.sf-prev { background: #e4e4e7; color: #18181b; }
.sf-prev:active, .sf-next:active { scale: 0.96; }
```

```js
import { enter, flip, measure } from "./motion-kit.js";

document.querySelectorAll('.step-form').forEach((form) => {
  const card = form.querySelector('.sf-card');
  const p1 = form.querySelector('.is-1'), p2 = form.querySelector('.is-2');
  const num = form.querySelector('.sf-num'), title = form.querySelector('.sf-title');

  function go(to) {
    const cur = Number(form.dataset.step);
    if (to === cur) return;
    const dir = to > cur ? 1 : -1;
    const first = measure(card);
    form.dataset.step = String(to);
    p1.hidden = to !== 1;
    p2.hidden = to !== 2;
    num.textContent = `${to} / 2`;
    title.textContent = to === 1 ? 'Basic item info' : 'Firing and mounting specs';
    flip(card, first, { feel: 'glide' });
    enter(to === 1 ? p1 : p2, { from: dir > 0 ? 'left' : 'right', distance: 16, feel: 'glide' });
  }

  form.querySelector('.sf-next').addEventListener('click', () => go(2));
  form.querySelector('.sf-prev').addEventListener('click', () => go(1));
});
```

- **Common mistakes**: step two has two more inputs than step one, so the card's bottom edge hard-jumps `48px` at the switch; on "Back" the new content still slides in from the right, wrecking the sense of direction.
- **Reduced motion**: the frame switches straight to the new height; step content only fades in place.
- **Check**: `--action "click:.sf-next" --action "click:.sf-prev"`. In the frames the frame grows smoothly and step two slides in from the right; on Back the frame shrinks and step one slides back from the left.

## Onboarding

- **Purpose**: guidance and brand. When paging, the main illustration and description move the same way, but the illustration leads with slightly larger travel while the title and subtext follow `45ms` later with smaller travel, giving a soft foreground/background parallax.
- **Feel**: illustration movement with `flow`; title and description follow with `glide` (staggered `45ms`); the bottom page indicator slider with `snap`.
- **How**: drive the current screen's three layers in order with `stagger([art, title, desc], { gap: 45, from: dir > 0 ? 'left' : 'right', distance: 18, feel: 'glide' })`; the bottom progress dots are a separate slider or mark the current page with a width transition. At most 3 onboarding screens, always with "Skip" at the top right.
- **Code**:

```html
<div class="onboard-card" data-idx="0">
  <div class="ob-stage">
    <div class="ob-art">◐ Spring physics sampling</div>
    <strong class="ob-title">Set feel by physical period</strong>
    <p class="ob-desc">Every motion picks from the four feels snap, glide, flow, pop; no hand-written curves.</p>
  </div>
  <div class="ob-bar">
    <div class="ob-dots"><i class="is-on"></i><i></i></div>
    <button class="ob-next" type="button">Next screen →</button>
  </div>
</div>
```

```css
.onboard-card { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 14px; background: #fff; overflow: hidden; }
.ob-stage { display: grid; gap: 6px; margin-bottom: 12px; }
.ob-art { height: 68px; border-radius: 10px; background: linear-gradient(135deg, #3e5a4b, #1f2a24); color: #faf8f1; display: grid; place-items: center; font-size: 13px; font-weight: 600; }
.ob-title { font-size: 14px; }
.ob-desc { margin: 0; font-size: 12px; color: #52525b; line-height: 1.5; }
.ob-bar { display: flex; align-items: center; justify-content: space-between; }
.ob-dots { display: flex; gap: 5px; }
.ob-dots i { width: 7px; height: 7px; border-radius: 99px; background: #d4d4d8; transition: width var(--spring-snap-duration) var(--spring-snap), background-color 180ms var(--ease-out); }
.ob-dots i.is-on { width: 20px; background: #18181b; }
.ob-next { padding: 6px 12px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ob-next:active { scale: 0.96; }
@media (prefers-reduced-motion: reduce) { .ob-dots i { transition: none; } }
```

```js
import { stagger } from "./motion-kit.js";

document.querySelectorAll('.onboard-card').forEach((card) => {
  const art = card.querySelector('.ob-art');
  const title = card.querySelector('.ob-title');
  const desc = card.querySelector('.ob-desc');
  const dots = [...card.querySelectorAll('.ob-dots i')];
  const slides = [
    ['◐ Spring physics sampling', 'Set feel by physical period', 'Every motion picks from the four feels snap, glide, flow, pop; no hand-written curves.'],
    ['▣ Slowed frame self-check', 'See the origin of every frame', 'A script slows animation tenfold into a grid of frames, so start, direction and settling are plain to see.'],
  ];

  card.querySelector('.ob-next').addEventListener('click', () => {
    const next = card.dataset.idx === '0' ? 1 : 0;
    const dir = next > Number(card.dataset.idx) ? 'left' : 'right';
    card.dataset.idx = String(next);
    [art.textContent, title.textContent, desc.textContent] = slides[next];
    dots.forEach((d, i) => d.classList.toggle('is-on', i === next));
    stagger([art, title, desc], { gap: 45, from: dir, distance: 18, feel: 'glide' });
  });
});
```

- **Common mistakes**: illustration and text rigidly bound in one big `<div>` translating at exactly the same speed, with no parallax depth; or the illustration flies left while the text drops from the top, directions fighting.
- **Reduced motion**: illustration and text only swap opacity in place; the dots switch directly.
- **Check**: `--action "click:.ob-next"`. In the frames the illustration slides in from the right first, title and body follow half a beat later in turn, and the current-page dot stretches and locks at the bottom.

## Permission request

- **Purpose**: origin and guidance. Instead of springing the browser/system permission dialog out of nowhere, the clicked "Enable camera / gyroscope" button expands itself into a primer card explaining why the permission is needed; the system API is called only after the user clicks "Continue".
- **Feel**: button expanding into the primer card with `glide`; explanation items surfacing with `out`; folding with `exit`.
- **How**: on clicking the trigger button, `flip(card, btn, { feel: 'glide' })` grows the primer card out of the button's measured rect, with the inner explanation and the "Continue" primary button surfacing `50ms` later via `enter()`; on cancel it shrinks back into the original button.
- **Code**:

```html
<div class="perm-box" data-open="false">
  <button class="perm-trigger" type="button">◎ Enable live placement preview (camera permission)</button>
  <div class="perm-card" hidden>
    <strong>Camera access is needed to preview the object's scale</strong>
    <p>The picture is composited live on this device only; no images are uploaded.</p>
    <div class="perm-actions">
      <button class="perm-cancel" type="button">Not now</button>
      <button class="perm-grant" type="button">Continue</button>
    </div>
  </div>
</div>
```

```css
.perm-box { position: relative; width: 300px; min-height: 118px; }
.perm-trigger { padding: 9px 14px; border: 1px solid #d4d4d8; border-radius: 10px; background: #fff; font: inherit; font-size: 13px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.perm-trigger:active { scale: 0.97; }
.perm-card { padding: 14px; border: 1px solid #3e5a4b; border-radius: 12px; background: #faf8f1; display: grid; gap: 6px; }
.perm-card[hidden] { display: none; }
.perm-card strong { font-size: 13.5px; color: #1f2a24; }
.perm-card p { margin: 0; font-size: 12px; color: #52525b; line-height: 1.5; }
.perm-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
.perm-cancel, .perm-grant { padding: 6px 12px; border: 0; border-radius: 8px; font: inherit; font-size: 12px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.perm-cancel { background: #e4e4e7; color: #18181b; }
.perm-grant { background: #3e5a4b; color: #fff; }
.perm-cancel:active, .perm-grant:active { scale: 0.96; }
```

```js
import { enter, flip } from "./motion-kit.js";

document.querySelectorAll('.perm-box').forEach((box) => {
  const btn = box.querySelector('.perm-trigger');
  const card = box.querySelector('.perm-card');
  const actions = box.querySelector('.perm-actions');

  btn.addEventListener('click', () => {
    box.dataset.open = 'true';
    card.hidden = false;
    btn.hidden = true;
    flip(card, btn, { feel: 'glide' });
    enter(actions, { from: 'up', distance: 6, feel: 'out', delay: 50 });
  });

  const close = (granted) => {
    box.dataset.open = 'false';
    btn.hidden = false;
    if (granted) btn.textContent = '✓ Live placement preview enabled';
    flip(btn, card, { feel: 'glide' });
    card.hidden = true;
  };
  box.querySelector('.perm-cancel').addEventListener('click', () => close(false));
  box.querySelector('.perm-grant').addEventListener('click', () => close(true));
});
```

- **Common mistakes**: the system permission dialog pops up as soon as the page opens, and users deny it before understanding the feature; the primer dialog pops out of `scale(0)` in the screen center, with no sign of which button triggered it.
- **Reduced motion**: button and primer card swap with an in-place fade.
- **Check**: `--action "click:.perm-trigger" --action "click:.perm-grant"`. In the frames the trigger button continuously opens into a warm paper-colored primer card, and after Continue it folds smoothly back into the button, updated to the granted state.

## Submit success

- **Purpose**: origin and feedback. After submit is clicked, the same surface first folds from a wide button into a centered round badge and draws a check, pauses for a moment, then expands from that badge into a full booking receipt card, never switching nodes.
- **Feel**: the button folding into a circle and expanding into the receipt both use `glide`; the check badge's light bounce uses `pop`.
- **How**: following the "one take inside a component" rule, the button, check badge and receipt card share one `.sub-surface` container. On click, first fold the button into a `40×40` round badge (**fold into a circle with `clip-path: inset(... round 20px)` or by transitioning width, height and radius directly; `scale` stretches the corners square**) and draw a white check; `360ms` later the same surface opens its clip again and grows into a `108px` tall receipt card, with the receipt details fading in from `6px` below.
- **Code**:

```html
<div class="submit-morph" data-stage="idle">
  <div class="sm-surface">
    <button class="sm-btn-label" type="button">Confirm gallery tour booking</button>
    <span class="sm-check" aria-hidden="true">
      <svg viewBox="0 0 24 24"><path d="M6.5 12.5 10.2 16.2 17.8 8.5"/></svg>
    </span>
    <div class="sm-receipt" hidden>
      <strong>✓ Booking confirmed · No. A-204</strong>
      <span>Sat 14:30 · Objects Museum, 2nd floor · click to reset</span>
    </div>
  </div>
</div>
```

```css
.submit-morph { width: 300px; min-height: 92px; display: grid; place-items: center; }
.sm-surface { position: relative; width: 220px; height: 42px; border-radius: 21px; background: #1f2a24; color: #faf8f1; overflow: hidden; display: grid; place-items: center; cursor: pointer; transition: width var(--spring-glide-duration) var(--spring-glide), height var(--spring-glide-duration) var(--spring-glide), border-radius var(--spring-glide-duration) var(--spring-glide), background-color 220ms var(--ease-out); }
.sm-btn-label { width: 100%; height: 100%; border: 0; background: none; color: inherit; font: inherit; font-size: 13px; cursor: pointer; transition: opacity 120ms var(--ease-exit); }
.sm-check { position: absolute; width: 24px; height: 24px; opacity: 0; pointer-events: none; transition: opacity 140ms var(--ease-out); }
.sm-check svg { width: 24px; height: 24px; fill: none; stroke: #fff; stroke-width: 2.2; stroke-linecap: round; stroke-linejoin: round; stroke-dasharray: 20; stroke-dashoffset: 20; transition: stroke-dashoffset 220ms 120ms var(--ease-out); }
.sm-receipt { padding: 12px 16px; width: 100%; display: grid; gap: 4px; text-align: left; }
.sm-receipt[hidden] { display: none; }
.sm-receipt strong { font-size: 13.5px; }
.sm-receipt span { font-size: 11.5px; color: #d5dfd7; }
.submit-morph[data-stage="tick"] .sm-surface { width: 42px; height: 42px; border-radius: 21px; background: #3e5a4b; }
.submit-morph[data-stage="tick"] .sm-btn-label { opacity: 0; pointer-events: none; }
.submit-morph[data-stage="tick"] .sm-check { opacity: 1; }
.submit-morph[data-stage="tick"] .sm-check svg { stroke-dashoffset: 0; }
.submit-morph[data-stage="done"] .sm-surface { width: 290px; height: 76px; border-radius: 14px; background: #3e5a4b; }
.submit-morph[data-stage="done"] .sm-btn-label, .submit-morph[data-stage="done"] .sm-check { opacity: 0; pointer-events: none; }
@media (prefers-reduced-motion: reduce) { .sm-surface, .sm-check svg { transition: none; } }
```

```js
import { enter, play, reduced } from "./motion-kit.js";

document.querySelectorAll('.submit-morph').forEach((box) => {
  const surface = box.querySelector('.sm-surface');
  const receipt = box.querySelector('.sm-receipt');

  surface.addEventListener('click', () => {
    if (box.dataset.stage === 'done') {
      receipt.hidden = true;
      box.dataset.stage = 'idle';
      return;
    }
    if (box.dataset.stage !== 'idle') return;
    if (reduced()) {
      box.dataset.stage = 'done';
      receipt.hidden = false;
      return;
    }
    box.dataset.stage = 'tick';
    play(surface, [{ scale: '1' }, { scale: '1.08', offset: 0.5 }, { scale: '1' }], { feel: 'pop', delay: 140 });
    setTimeout(() => {
      box.dataset.stage = 'done';
      receipt.hidden = false;
      enter(receipt, { from: 'up', distance: 6, feel: 'out', delay: 80 });
    }, 460);
  });
});
```

- **Common mistakes**: squeezing the pill button into a narrow block with `scaleX(0.19)`, stretching its corners like blades; the button disappears and a result card suddenly flashes in somewhere else.
- **Reduced motion**: skip the intermediate circle; the button expands directly into the booking receipt card.
- **Check**: `--action "click:.sm-surface"`, with `--timeline 1100@.submit-morph` for the frame sheet. The pill button first folds toward the center into a perfect circle and draws a white check, then the same green circle grows wider and taller into the booking receipt card.
