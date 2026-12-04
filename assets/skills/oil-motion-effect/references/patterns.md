# Interface motion effect library

Main entry: [SKILL.md](../SKILL.md). Find the card for the element you are building, and read only the cards you need.

## Contents

- [Categories](#categories)
- [How to read a card](#how-to-read-a-card)
- [Sample card: segmented control and tab slider](#sample-card-segmented-control-and-tab-slider)
- [Sample card: popover menus and bubbles](#sample-card-popover-menus-and-bubbles)

## Categories

| Category | Contents | File |
| --- | --- | --- |
| Feedback | Press, toggle, check, copy success, like and favorite, submitting button, input error, drag pick-up, long-press progress | [patterns-feedback.md](patterns-feedback.md) |
| State switches | Expand/collapse, modal dialog, bottom sheets and drawers, toast, list add/remove/reorder, card expands into detail, icon morph, light/dark switch, search box expand | [patterns-transition.md](patterns-transition.md) |
| Entrances | First-screen choreography, text line by line, image reveal, skeleton to content, empty states | [patterns-entrance.md](patterns-entrance.md) |
| Scroll and pointer | Scroll progress, scroll-driven chapters, snapping chapters, restrained parallax, sticky header shrink, magnetic buttons, cursor highlight, 3D tilt cards, drag inertia, horizontal cards, stepped wheel switching, hover link floating preview | [patterns-scroll.md](patterns-scroll.md) |
| Scroll narrative and pinned stage | Pinned segments, horizontal scroll, image sequence, text revealed by scroll, parallax layers, grid expansion | [patterns-scroll-story.md](patterns-scroll-story.md) |
| Page transitions | Same-page view transition, cross-page view transition, mask transition, list to detail, restore position on back | [patterns-page.md](patterns-page.md) |
| Numbers and charts | Number roll, chart first draw, data update interpolation, progress ring, a live data row added | [patterns-data.md](patterns-data.md) |
| Cards | Card stack swipe away, fan out, flip card (with sheen), ring carousel, scroll stacking, card expands into full page, card hover tilt and sheen, accordion horizontal cards | [patterns-card.md](patterns-card.md) |
| One take | Search: button grows into an input, then a results panel; upload: file block lands as a row, progress bar shrinks to a check; scroll-driven shopping one take; click-driven list to detail to full screen; cross-page view transition one take | [patterns-one-take.md](patterns-one-take.md) |
| Highlight moments | Red overflow bleed (like), water ripple (pop), liquid fill, squash and stretch, jelly settle, paper plane flies off, swallow (shopping bag), sun turns into moon, sheen sweep, star twinkle | [patterns-delight.md](patterns-delight.md) |
| AI and chat | Streaming reply token by token, thinking, tool-call card expand/collapse, code block appears, citation sources float up, stop generating, old answer folds away on regenerate | [patterns-ai.md](patterns-ai.md) |
| Navigation and workspace | Bottom tab bar switch, sidebar collapse/expand, ⌘K command palette, dropdown select, tooltip, stepper progress, pagination switch, status pill expand, magnetic icon dock | [patterns-navigation.md](patterns-navigation.md) |
| Gestures and touch | Pull to refresh, swipe a list row left to reveal actions, pinch-zoom images, draggable snapping bottom sheet, long-press context menu, edge back gesture, 2D canvas pan and zoom | [patterns-gesture.md](patterns-gesture.md) |
| Text and typography | Headline word-by-word reveal, character scramble, seamless marquee, number counting, gradient sheen sweeping once, keyword rotation | [patterns-text.md](patterns-text.md) |
| Ambience and background | Restrained fluid gradient background, grain texture, aurora bands, gyroscope tilt parallax | [patterns-ambient.md](patterns-ambient.md) |
| Media and players | Player controls, image viewer, video cover to playback | [patterns-media.md](patterns-media.md) |
| Forms, onboarding and flows | Multi-step form, onboarding, permission request, submit success | [patterns-form.md](patterns-form.md) |
| Gamification and motivation | Streaks, achievement unlock, progress milestones, success celebration | [patterns-game.md](patterns-game.md) |

Segmented controls/tabs and popover menus are the two most common kinds; their sample cards live in this file.

## How to read a card

Every card is written in the same order:

- **Purpose**: which of feedback, origin, guidance, brand.
- **Feel**: which feel variable to use, see [feel.md](feel.md).
- **How**: key steps and concrete values.
- **Code**: the smallest implementation you can adapt directly, native CSS and JS by default; when the project already has a motion library, switch to the library's syntax with the same parameters.
- **Common mistakes**: what AI most easily writes.
- **Reduced motion**: the substitute when "reduce motion" is on.
- **Check**: which actions to pass to `motion_check.mjs` and what the frames should show.

The `--spring-*` and `--ease-*` variables in the code all come from `spring.mjs --tokens`.

## Sample card: segmented control and tab slider

- **Purpose**: origin. You can see where the selection moved from and to.
- **Feel**: `snap`.
- **How**: the selected background is a separate slider that slides under the new option on switch, its width changing too; not the old one going dark and the new one lighting up. Text color switches instantly with no separate fade. On first display, window resize and font load, place it directly; never grow it from 0 width.
- **Code**:

```html
<div class="seg" role="tablist">
  <span class="seg-thumb" aria-hidden="true"></span>
  <button role="tab" aria-selected="true">Day</button>
  <button role="tab" aria-selected="false">Week</button>
  <button role="tab" aria-selected="false">Month</button>
</div>
```

```css
.seg { position: relative; display: inline-flex; padding: 3px; border-radius: 10px; background: #eee; }
.seg button { position: relative; z-index: 1; padding: 6px 14px; border: 0; background: none; font: inherit; }
.seg-thumb {
  position: absolute; inset-block: 3px; left: 0; width: var(--w, 0); border-radius: 8px; background: #fff;
  translate: var(--x, 0) 0;
  transition: translate var(--spring-snap-duration) var(--spring-snap), width var(--spring-snap-duration) var(--spring-snap);
}
.seg.no-anim .seg-thumb { transition: none; }
@media (prefers-reduced-motion: reduce) { .seg-thumb { transition: none; } }
```

```js
function place(seg, animate = true) {
  const tab = seg.querySelector('[aria-selected="true"]');
  seg.classList.toggle('no-anim', !animate);
  seg.style.setProperty('--x', tab.offsetLeft + 'px');
  seg.style.setProperty('--w', tab.offsetWidth + 'px');
}
document.querySelectorAll('.seg').forEach((seg) => {
  place(seg, false);
  seg.addEventListener('click', (e) => {
    const tab = e.target.closest('[role="tab"]');
    if (!tab) return;
    seg.querySelectorAll('[role="tab"]').forEach((t) => t.setAttribute('aria-selected', t === tab));
    place(seg);
  });
  new ResizeObserver(() => place(seg, false)).observe(seg);
});
```

- **Common mistakes**: each option changes its own background, no origin; the slider animates `left`; the slider grows from 0 width when the page opens; keyframe animation that replays from the start on rapid clicks.
- **Reduced motion**: the slider jumps into place.
- **Check**: `--action "click:.seg [role=tab]:last-child" --action "spam:.seg [role=tab]:nth-child(3)"`. In the frames the slider slides continuously with no flash; rapid clicks never replay from the start.

## Sample card: popover menus and bubbles

- **Purpose**: origin and feedback. The menu grows out of the button and folds back into it on close.
- **Feel**: open with `--ease-out` 200ms; close with `--ease-exit` 130ms.
- **How**: set `transform-origin` on the side near the button (`top` when the menu is below the button). Open from 0.96×, offset 4px toward the button and fully transparent, to 1×, in place and opaque. Menu items appear together, not flying in one by one; menus are a high-frequency operation. Close faster than open.
- **Code**:

```css
.menu {
  position: absolute; top: calc(100% + 6px); left: 0; transform-origin: top left;
  opacity: 0; scale: 0.96; translate: 0 -4px; visibility: hidden; pointer-events: none;
  transition: opacity 130ms var(--ease-exit), scale 130ms var(--ease-exit), translate 130ms var(--ease-exit), visibility 0s 130ms;
}
.menu[data-open="true"] {
  opacity: 1; scale: 1; translate: 0 0; visibility: visible; pointer-events: auto;
  transition: opacity 200ms var(--ease-out), scale 200ms var(--ease-out), translate 200ms var(--ease-out), visibility 0s;
}
@media (prefers-reduced-motion: reduce) { .menu { scale: 1; translate: 0 0; } }
```

- **Common mistakes**: growing from the screen center or `scale(0)`; toggling with `display: none` so it vanishes on close; items flying in one by one; open and close equally slow.
- **Reduced motion**: keep only the opacity change.
- **Check**: `--action "click:<menu button>" --action "key:Escape"`. In the frames the menu unfolds from the button's lower edge, closes faster, and the last frame disappears cleanly.
