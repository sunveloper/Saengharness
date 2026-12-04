# AI and chat interface motion

Main entry: [patterns.md](patterns.md).

## Contents

- [Streaming reply token by token](#streaming-reply-token-by-token)
- [Thinking](#thinking)
- [Tool-call card expand and collapse](#tool-call-card-expand-and-collapse)
- [Code block appears](#code-block-appears)
- [Citation sources float up](#citation-sources-float-up)
- [Stop generating](#stop-generating)
- [Old answer folds away on regenerate](#old-answer-folds-away-on-regenerate)

## Streaming reply token by token

- **Purpose**: guidance and feedback. Long answers surface smoothly in semantic chunks like ink on paper, so the eye does not chase a blinking cursor.
- **Feel**: each chunk with `--ease-out` `180ms`; the frame grows with content using `glide`.
- **How**: append nodes per streamed chunk (3–8 words per `<span class="ai-chunk">`) instead of splitting every character into its own DOM node or hard-jumping letter by letter with a blinking bar. Each chunk transitions from `opacity: 0; translate: 0 3px; filter: blur(2px)` to sharp and in place within `180ms`; text already settled is never re-laid out or re-animated.
- **Code**:

```html
<div class="ai-stream-box">
  <div class="ai-stream-out" aria-live="polite">
    <span class="ai-chunk is-in">Motion does three things first: </span>
  </div>
  <button class="ai-stream-btn" type="button">Continue streaming</button>
</div>
```

```css
.ai-stream-box { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.ai-stream-out { min-height: 54px; margin-bottom: 10px; font-size: 14px; line-height: 1.65; color: #18181b; }
.ai-chunk { display: inline-block; }
.ai-stream-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ai-stream-btn:active { scale: 0.97; }
```

```js
import { enter } from "./motion-kit.js";

document.querySelectorAll('.ai-stream-box').forEach((box) => {
  const out = box.querySelector('.ai-stream-out');
  const chunks = ['feedback for the main action, ', 'origin for state switches, ', 'one entrance on first visit, ', 'everything else stays quiet.'];
  box.querySelector('.ai-stream-btn').addEventListener('click', () => {
    out.innerHTML = '<span class="ai-chunk">Motion does three things first: </span>';
    chunks.forEach((text, i) => {
      setTimeout(() => {
        const span = document.createElement('span');
        span.className = 'ai-chunk';
        span.textContent = text;
        out.appendChild(span);
        enter(span, { from: 'up', distance: 3, feel: 'out' });
      }, (i + 1) * 95);
    });
  });
});
```

- **Common mistakes**: a fake typewriter switching `textContent` per character with a thick black cursor blinking fast, tiring to read; reassigning the whole `innerHTML` on every new chunk, so earlier words flash repeatedly.
- **Reduced motion**: new chunks are appended with `opacity: 1` directly, no blur reveal.
- **Check**: `--action "click:.ai-stream-btn"`, or add `--timeline 2000` to record a real-time timeline sheet. In the frames earlier text stays still as print; only the newest chunk at the end condenses softly from light to dark.

## Thinking

- **Purpose**: feedback. Shows the model is reasoning and the interface is not frozen, without stealing attention from the body text.
- **Feel**: three dots breathing with a `140ms` phase offset, `1100ms` per cycle; fold away on completion with `glide`.
- **How**: keep at most this one loop in the whole conversation area. Three `5px` dots pass a slight phase of `opacity: 0.3 → 1` and `translate: 0 0 → 0 -2px`, or a slowly breathing dot left of a summary line; as soon as the first text starts streaming, stop the loop at once and fold the thinking time into static grey text.
- **Code**:

```html
<div class="ai-think" data-thinking="false">
  <div class="ai-think-bar">
    <span class="ai-think-dots" aria-hidden="true"><i></i><i></i><i></i></span>
    <span class="ai-think-label">Thought for 2.4 s · sorted out 3 motion constraints</span>
  </div>
  <button class="ai-think-btn" type="button">Toggle thinking state</button>
</div>
```

```css
.ai-think { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.ai-think-bar { display: flex; align-items: center; gap: 8px; margin-bottom: 10px; padding: 8px 10px; border-radius: 8px; background: #f4f4f5; font-size: 13px; color: #52525b; }
.ai-think-dots { display: inline-flex; gap: 4px; align-items: center; }
.ai-think-dots i { width: 5px; height: 5px; border-radius: 50%; background: #18181b; opacity: 0.35; translate: 0 0; transition: opacity 220ms var(--ease-out), translate 220ms var(--ease-out); }
.ai-think[data-thinking="true"] .ai-think-dots i { opacity: 1; translate: 0 -2px; }
.ai-think[data-thinking="true"] .ai-think-dots i:nth-child(2) { transition-delay: 80ms; }
.ai-think[data-thinking="true"] .ai-think-dots i:nth-child(3) { transition-delay: 160ms; }
.ai-think-btn { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.ai-think-btn:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .ai-think-dots i, .ai-think[data-thinking="true"] .ai-think-dots i { translate: 0 0; transition: none; } }
```

```js
import { reduced } from "./motion-kit.js";

document.querySelectorAll('.ai-think').forEach((box) => {
  const label = box.querySelector('.ai-think-label');
  const dots = [...box.querySelectorAll('.ai-think-dots i')];
  let anims = [];
  box.querySelector('.ai-think-btn').addEventListener('click', () => {
    const next = box.dataset.thinking !== 'true';
    box.dataset.thinking = next;
    label.textContent = next ? 'Reasoning about feel and physics parameters…' : 'Thought for 2.4 s · sorted out 3 motion constraints';
    anims.forEach((a) => a.cancel());
    anims = [];
    if (next && !reduced()) {
      anims = dots.map((dot, i) => dot.animate([
        { opacity: 0.3, transform: 'translateY(0)' },
        { opacity: 1, transform: 'translateY(-2.5px)', offset: 0.45 },
        { opacity: 0.3, transform: 'translateY(0)' },
      ], { duration: 960, delay: i * 140, iterations: 2, easing: 'cubic-bezier(.4, 0, .2, 1)' }));
    }
  });
});
```

- **Common mistakes**: large colorful streaming borders and huge spinning icons whirling together; thinking is over and the body is out, yet the thinking bar at the top still blinks forever.
- **Reduced motion**: the dots do not move up and down; only static "Reasoning…" and "Thought for 2.4 s" labels switch.
- **Check**: `--action "click:.ai-think-btn"`. In the frames the three small dots rise and fall slightly in phase and come to rest at once after switching to done.

## Tool-call card expand and collapse

- **Purpose**: origin. Shows clearly which tool the model called; parameters and results draw out naturally below the title row without abruptly pushing the conversation below.
- **Feel**: expand with `glide`; collapse with `--ease-exit` `180ms`; arrow rotation with `snap`.
- **How**: the outer layer transitions height with `grid-template-rows: 0fr → 1fr`, the inner `.tool-inner` sets `overflow: hidden`, and the parameter area fades in `40ms` later from `opacity: 0; translate: 0 -4px`. On collapse the content fades out within `120ms` first, then the frame folds within `180ms`.
- **Code**:

```html
<div class="tool-card" data-open="false">
  <button class="tool-head" type="button" aria-expanded="false">
    <span class="tool-title">✓ Ran <code>spring.mjs --tokens</code></span>
    <span class="tool-chevron" aria-hidden="true">▾</span>
  </button>
  <div class="tool-grid">
    <div class="tool-inner">
      <pre class="tool-payload">--spring-snap: linear(0, 0.0543, ..., 1);
--spring-snap-duration: 229ms;</pre>
    </div>
  </div>
</div>
```

```css
.tool-card { width: 300px; border: 1px solid #e4e4e7; border-radius: 10px; background: #fafafa; }
.tool-head { display: flex; align-items: center; justify-content: space-between; width: 100%; padding: 10px 12px; border: 0; background: none; font: inherit; font-size: 13px; cursor: pointer; transition: scale 100ms var(--ease-out); }
.tool-head:active { scale: 0.985; }
.tool-chevron { display: inline-block; transition: rotate var(--spring-snap-duration) var(--spring-snap); }
.tool-grid { display: grid; grid-template-rows: 0fr; transition: grid-template-rows 180ms var(--ease-exit); }
.tool-inner { overflow: hidden; }
.tool-payload { margin: 0; padding: 0 12px 10px; font: 12px/1.5 ui-monospace, SFMono-Regular, Menlo, monospace; color: #3f3f46; opacity: 0; translate: 0 -4px; transition: opacity 120ms var(--ease-exit), translate 120ms var(--ease-exit); }
.tool-card[data-open="true"] .tool-chevron { rotate: 180deg; }
.tool-card[data-open="true"] .tool-grid { grid-template-rows: 1fr; transition: grid-template-rows var(--spring-glide-duration) var(--spring-glide); }
.tool-card[data-open="true"] .tool-payload { opacity: 1; translate: 0 0; transition: opacity 200ms 40ms var(--ease-out), translate 200ms 40ms var(--ease-out); }
@media (prefers-reduced-motion: reduce) { .tool-chevron, .tool-grid, .tool-payload { translate: 0 0; transition: none; } }
```

```js
document.querySelectorAll('.tool-card').forEach((card) => {
  const btn = card.querySelector('.tool-head');
  btn.addEventListener('click', () => {
    const open = card.dataset.open !== 'true';
    card.dataset.open = open;
    btn.setAttribute('aria-expanded', open);
  });
});
```

- **Common mistakes**: a hard switch with `display: none` makes the answer below jump instantly; transitioning `max-height: 2000px` leaves the first half second of collapse with no response.
- **Reduced motion**: switch expanded and collapsed directly, no height interpolation or arrow rotation.
- **Check**: `--action "click:.tool-head" --action "spam:.tool-head"`. In the frames the tool result pushes out smoothly below the title, and on rapid clicks turns back smoothly from midway.

## Code block appears

- **Purpose**: origin and feedback. When streaming hits a code block, the code container opens and settles steadily first, and the copy button at the top right gives a crisp press and check switch.
- **Feel**: code container surfaces with `glide`; copy button state switch with `snap`.
- **How**: when a fenced code block is detected, first unfold the dark or light grey code container into place with `transform-origin: top center` from `opacity: 0; translate: 0 6px; scale: 0.985` (never growing from `scale(0)`), with the inner code lines fading in by block, so the whole page border does not flash with every added line.
- **Code**:

```html
<div class="code-stage" data-shown="true">
  <div class="code-card">
    <div class="code-top">
      <span>swift</span>
      <button class="code-copy" type="button" data-copied="false">
        <span class="cp-idle">Copy</span>
        <span class="cp-done">✓ Copied</span>
      </button>
    </div>
    <pre class="code-body">.spring(duration: 0.28, bounce: 0.12)</pre>
  </div>
  <button class="code-replay" type="button">Replay code block entrance</button>
</div>
```

```css
.code-stage { width: 300px; }
.code-card { margin-bottom: 10px; border-radius: 10px; background: #18181b; color: #f4f4f5; overflow: hidden; transform-origin: top center; opacity: 0; translate: 0 6px; scale: 0.985; transition: opacity 150ms var(--ease-exit), translate 150ms var(--ease-exit), scale 150ms var(--ease-exit); }
.code-stage[data-shown="true"] .code-card { opacity: 1; translate: 0 0; scale: 1; transition: opacity 220ms var(--ease-out), translate var(--spring-glide-duration) var(--spring-glide), scale var(--spring-glide-duration) var(--spring-glide); }
.code-top { display: flex; align-items: center; justify-content: space-between; padding: 7px 12px; border-bottom: 1px solid #27272a; font-size: 12px; color: #a1a1aa; }
.code-copy { position: relative; width: 64px; height: 24px; border: 1px solid #3f3f46; border-radius: 6px; background: #27272a; color: #f4f4f5; font: inherit; font-size: 11px; cursor: pointer; overflow: hidden; transition: scale 100ms var(--ease-out); }
.code-copy:active { scale: 0.95; }
.code-copy span { position: absolute; inset: 0; display: grid; place-items: center; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.code-copy .cp-done { translate: 0 100%; opacity: 0; color: #86efac; }
.code-copy[data-copied="true"] .cp-idle { translate: 0 -100%; opacity: 0; }
.code-copy[data-copied="true"] .cp-done { translate: 0 0; opacity: 1; }
.code-body { margin: 0; padding: 12px; font: 12px/1.5 ui-monospace, SFMono-Regular, Menlo, monospace; }
.code-replay { padding: 7px 14px; border: 0; border-radius: 8px; background: #18181b; color: #fff; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out); }
.code-replay:active { scale: 0.97; }
@media (prefers-reduced-motion: reduce) { .code-card, .code-stage[data-shown="true"] .code-card, .code-copy span { translate: 0 0; scale: 1; transition: opacity 120ms var(--ease-out); } }
```

```js
document.querySelectorAll('.code-stage').forEach((stage) => {
  const copy = stage.querySelector('.code-copy');
  copy.addEventListener('click', () => {
    copy.dataset.copied = copy.dataset.copied !== 'true';
  });
  stage.querySelector('.code-replay').addEventListener('click', () => {
    stage.dataset.shown = 'false';
    setTimeout(() => { stage.dataset.shown = 'true'; }, 170);
  });
});
```

- **Common mistakes**: before the closing backticks arrive, the code block flickers back and forth between a plain paragraph and a dark box; the code block pops out of `scale(0)`.
- **Reduced motion**: the code block only fades in over `120ms`; the copy label switches directly.
- **Check**: `--action "click:.code-copy" --action "click:.code-replay"`. In the frames the code block settles steadily from its top edge and the copy button slides its label up and down to switch.

## Citation sources float up

- **Purpose**: guidance and origin. After the answer finishes, the source tags at the bottom float up one after another in a tight stagger; hovering or clicking a superscript expands a summary card from it.
- **Feel**: source pills float up with `--ease-out` `200ms` (staggered `45ms`); the preview bubble expands with `--ease-out` `200ms`.
- **How**: once the answer body settles, 3 source pills float up in turn from `opacity: 0; translate: 0 4px`, total within `300ms`. Clicking the `[1]` superscript in the body floats the source preview card out with `transform-origin: bottom left` from `scale: 0.96; translate: 0 4px; opacity: 0`.
- **Code**:

```html
<div class="cite-box" data-open="false">
  <p class="cite-text">Spring stiffness is converted from the undamped period <button class="cite-sup" type="button" aria-label="View citation 1">[1]</button>, keeping the same physics parameters across platforms.</p>
  <div class="cite-pop" role="region" aria-label="Citation preview" hidden>
    <strong>Apple HIG · Motion</strong>
    <span>Spring duration maps to the undamped period response, bounce maps to 1 - ζ.</span>
  </div>
  <div class="cite-chips">
    <span class="cite-chip">1 · Apple HIG</span>
    <span class="cite-chip">2 · Web Animations</span>
    <span class="cite-chip">3 · Compose Spring</span>
  </div>
</div>
```

```css
.cite-box { position: relative; width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.cite-text { margin: 0 0 10px; font-size: 13px; line-height: 1.6; }
.cite-sup { padding: 1px 6px; border: 0; border-radius: 5px; background: #e4e4e7; color: #18181b; font: 600 11px/1.4 inherit; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 150ms var(--ease-out); }
.cite-sup:active { scale: 0.92; }
.cite-pop { margin-bottom: 10px; padding: 10px 12px; border: 1px solid #d4d4d8; border-radius: 10px; background: #fafafa; font-size: 12px; display: grid; gap: 2px; }
.cite-pop[hidden] { display: none; }
.cite-chips { display: flex; flex-wrap: wrap; gap: 6px; }
.cite-chip { padding: 3px 9px; border-radius: 999px; background: #f4f4f5; font-size: 11px; color: #52525b; }
```

```js
import { enter, exit, stagger } from "./motion-kit.js";

document.querySelectorAll('.cite-box').forEach((box) => {
  const pop = box.querySelector('.cite-pop');
  stagger(box.querySelectorAll('.cite-chip'), { gap: 45, distance: 4, feel: 'out' });
  box.querySelector('.cite-sup').addEventListener('click', () => {
    const next = box.dataset.open !== 'true';
    box.dataset.open = next;
    next ? enter(pop, { from: 'down', distance: 4, scale: 0.96, origin: 'top left', feel: 'out' })
         : exit(pop, { to: 'up', distance: 4, scale: 0.96, feel: 'out' });
  });
});
```

- **Common mistakes**: a dozen source cards queue up and take 1.5 seconds to finish; the preview bubble pops out of the page center with no visible relation to the `[1]` superscript.
- **Reduced motion**: source pills and the preview card keep only opacity changes, no translate or scale.
- **Check**: `--action "click:.cite-sup"`. In the frames the citation preview card unfolds right below the superscript and closes faster.

## Stop generating

- **Purpose**: feedback. In the frame the user clicks "Stop", output is cut off and the interface settles at once; text never keeps spilling out for half a second.
- **Feel**: button press with `--ease-out` `100ms`; the icon switching from the square stop block back to the send arrow with `snap`.
- **How**: the instant of click, cancel the streaming timer or request; the trailing half chunk freezes in place (never deleted backward), followed by a static light grey "Stopped" mark; the square icon in the button shrinks away in place and the send arrow floats back with `--spring-snap`.
- **Code**:

```html
<div class="stop-gen" data-running="true">
  <div class="stop-out">
    <span>Converting per-platform code from physics parameters</span>
    <em class="stop-tag">Stopped</em>
  </div>
  <button class="stop-btn" type="button">
    <span class="st-ico is-stop">■ Stop generating</span>
    <span class="st-ico is-send">↑ Ask a follow-up</span>
  </button>
</div>
```

```css
.stop-gen { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.stop-out { margin-bottom: 10px; font-size: 13px; line-height: 1.6; color: #18181b; }
.stop-tag { display: inline-block; margin-left: 6px; padding: 1px 7px; border-radius: 6px; background: #f4f4f5; color: #71717a; font-size: 11px; font-style: normal; opacity: 1; scale: 1; transition: opacity 160ms var(--ease-out), scale var(--spring-snap-duration) var(--spring-snap); }
.stop-gen[data-running="true"] .stop-tag { opacity: 0; scale: 0.92; pointer-events: none; }
.stop-btn { position: relative; width: 118px; height: 34px; border: 0; border-radius: 999px; background: #18181b; color: #fff; font: inherit; font-size: 13px; cursor: pointer; overflow: hidden; transition: scale 100ms var(--ease-out), background-color 180ms var(--ease-out); }
.stop-btn:active { scale: 0.96; }
.stop-gen[data-running="false"] .stop-btn { background: #3f3f46; }
.st-ico { position: absolute; inset: 0; display: grid; place-items: center; transition: translate var(--spring-snap-duration) var(--spring-snap), opacity 140ms var(--ease-out); }
.stop-gen[data-running="true"] .is-send { translate: 0 100%; opacity: 0; }
.stop-gen[data-running="false"] .is-stop { translate: 0 -100%; opacity: 0; }
.stop-gen[data-running="false"] .is-send { translate: 0 0; opacity: 1; }
@media (prefers-reduced-motion: reduce) { .stop-tag, .st-ico { translate: 0 0; scale: 1; transition: none; } }
```

```js
document.querySelectorAll('.stop-gen').forEach((box) => {
  box.querySelector('.stop-btn').addEventListener('click', () => {
    box.dataset.running = box.dataset.running !== 'true';
  });
});
```

- **Common mistakes**: after clicking stop it waits for the current buffer queue to finish, so users think the click missed and click twice more; clearing all generated text after stopping.
- **Reduced motion**: button state and the "Stopped" mark switch directly.
- **Check**: `--action "click:.stop-btn"`. In the frames it shrinks on press; on release the stop icon exits upward, the follow-up label rises into place, and "Stopped" appears at the end of the body in sync.

## Old answer folds away on regenerate

- **Purpose**: origin. Shows that the old answer is folded and replaced and the new answer grows again from the same place, avoiding a sudden full-screen white flash.
- **Feel**: old answer folds with `--ease-exit` `260ms`; new answer expands with `glide`.
- **How**: on clicking "Regenerate", the old answer first shrinks slightly toward the top within `260ms` (`opacity: 0; translate: 0 -6px; scale: 0.985`), then the container height smoothly catches the new answer's first chunk via `grid-template-rows`, and the version indicator (e.g. `2 / 2`) flips with `snap`.
- **Code**:

```html
<div class="regen-box" data-phase="ready" data-ver="1">
  <div class="regen-head">
    <span class="regen-ver">Version <b class="v-num">1 / 2</b></span>
    <button class="regen-btn" type="button">↻ Regenerate</button>
  </div>
  <div class="regen-body">
    <p class="regen-content">Old answer: rebuild the spring curve with 24 CSS linear() sample points.</p>
  </div>
</div>
```

```css
.regen-box { width: 300px; padding: 14px; border: 1px solid #e4e4e7; border-radius: 12px; background: #fff; }
.regen-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 10px; font-size: 12px; color: #71717a; }
.regen-btn { padding: 5px 11px; border: 1px solid #d4d4d8; border-radius: 7px; background: #fff; color: #18181b; font: inherit; cursor: pointer; transition: scale 100ms var(--ease-out), background-color 150ms var(--ease-out); }
.regen-btn:active { scale: 0.96; }
.regen-body { transform-origin: top center; }
.regen-content { margin: 0; padding: 10px 12px; border-radius: 8px; background: #f4f4f5; font-size: 13px; line-height: 1.55; color: #18181b; }
```

```js
import { enter, exit } from "./motion-kit.js";

document.querySelectorAll('.regen-box').forEach((box) => {
  const body = box.querySelector('.regen-body');
  const content = box.querySelector('.regen-content');
  const ver = box.querySelector('.v-num');
  box.querySelector('.regen-btn').addEventListener('click', async () => {
    const nextVer = box.dataset.ver === '1' ? '2' : '1';
    await exit(body, { to: 'up', distance: 6, scale: 0.985 });
    box.dataset.ver = nextVer;
    ver.textContent = `${nextVer} / 2`;
    content.textContent = nextVer === '2'
      ? 'New answer: the same response and bounce convert directly to SwiftUI, Compose and Motion parameters.'
      : 'Old answer: rebuild the spring curve with 24 CSS linear() sample points.';
    enter(body, { from: 'down', distance: 6, scale: 0.985, origin: 'top center', feel: 'glide' });
  });
});
```

- **Common mistakes**: the old answer vanishes instantly on regenerate, the page height collapses and then shoots back up; old and new answers overlap in a crossfade with ghosted text.
- **Reduced motion**: old and new answers only swap opacity over `120ms`, no upward fold.
- **Check**: `--action "click:.regen-btn"`. In the frames the old answer folds slightly upward and fades out, then the new answer spreads smoothly from the top edge, with the version number updating in sync.
