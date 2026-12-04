# Scroll narrative

## Scroll motion for landing pages

For landing pages, brand pages, product launch pages, and exhibition pages, scroll motion is accepted together with the three basic motion points in [motion](motion.md); documents, articles, tools, and admin consoles do not get it. Implement with a mature motion library; see "Motion library" below.

**Two things are required**: sections below the first screen use content-driven section entrances; at least one scroll-driven narrative segment in which the protagonist visibly changes during scrolling. **Pick techniques per page**: first-screen depth, wordmark collapsing into the nav, single continuous shot, chapter transition shots, background color changing with chapters, a manifesto lighting up word by word. From the page's main visual and content, pick the most fitting one, write it into the storyboard with the reason; do not default every page to pinning the first screen and zooming.

### First-screen depth (for pages whose first screen has clear foreground/background layers)

The first screen is a pinned stage; scrolling directly drives the layers inside, and scrolling back plays it in reverse:

- The first screen is pinned for 100–200vh of scroll distance; on narrow screens it may shrink to 80–120vh.
- At least two layers change at different speeds or directions, e.g. the foreground pushes in while the background drifts slowly, or the main visual and the headline pull apart in scale; the background layer moves slowest, the foreground fastest.
- The amplitude must be big enough to see at a glance while actually scrolling: the main layer scales by at least 15%, or moves at least 15vh. Below that, it just looks like the page scrolling normally.
- The headline is a graphic layer and may scale and have parallax; body text, buttons, and forms do not scale or get parallax, and stay readable and clickable while pinned.
- The end state must hand off to the next section: the main visual shrinks into the next section's position, the headline recedes into a background texture, or the picture makes way for the next section's protagonist. Do not let the whole block simply get pushed away after unpinning.

When the first screen is a full-bleed brand wordmark, use "Wordmark collapsing into the nav" below. When the first screen is other full-bleed text, a product interface, or pure typography, depth may not fit; the scroll-driven narrative can be placed later.

### Wordmark collapsing into the nav (for pages whose first screen is a full-bleed brand wordmark)

The first screen is the brand name itself, and on scroll it shrinks into the logo in the nav bar. One element delivers both the full-bleed text skeleton and a scroll-driven narrative segment; it suits studios, brands, and portfolios with short names and characterful letterforms:

- The first screen holds only this one wordmark, filling the content width; on narrow screens it also stays on one line filling the width; the nav does not hold a second logo.
- Scroll-driven, over 60–100vh of scroll, the wordmark shrinks along a path to the position and size of the nav logo, and scrolling back enlarges it again. The end state is the logo in the nav, with position and size measured from the actual nav, so the handoff does not jump.
- Scale the same element's transform; do not animate font size; the wordmark is SVG, or uses a font size computed from the container width.
- As the wordmark gives up the first screen, the next section's content has already entered the picture, leaving no full screen of blank.
- The wordmark shrinking from full-bleed into the nav logo is a clear scale of the protagonist and one handoff, counting as one scroll-driven narrative segment; do not add first-screen depth on the same page.
- With reduce motion, the wordmark stays on the first screen without scaling, and the nav shows the logo from the start.

### Content-driven section entrances (required, scroll-triggered)

Each section below the first screen enters once when scrolled into place, and does not replay when scrolling back. The entrance is derived from the section's content and material, and follows physical intuition: weighty things drop with overshoot and settle, light things have air resistance, mechanical things click into place.

| Section content | Entrance |
| --- | --- |
| Cards, physical objects, price tags | Drop with weight and settle; for overshoot amplitude see "Feel" in [motion](motion.md); the next card is brought out by the previous one |
| Lists, timelines, steps | Unfold in reading direction in turn; connector lines draw first, nodes land afterward |
| Numbers, metrics | Roll to the target value, high digits stop first and the last digit last; for ones that do not start from 0, roll from the original value |
| Lines, charts, paths | Traced along the direction of the data or flow; slightly enlarge once when the endpoint settles |
| Images, photos | A mask reveals from the direction of the picture's subject, while the image shrinks back from 1.08 to 1 |
| Paper, cloth, labels | Fast then slow, with a little rotation before straightening, as if set down on a table |
| Metal, machinery, hardware | Short and snappy into place, no soft bounce, may carry one very small recoil |
| Headlines, slogans | Rise from a mask by word or line, letter-spacing tightening from slightly loose |

Rules:
- Write each section's entrance into the storyboard: design key sections' entrances individually by content, and keep ordinary sections to one uniform, restrained rhythm; do not apply the same fade-up across the whole page.
- Curves use a spring or inertia, with parameters taken per material from the "Feel" table in [motion](motion.md); do not use the default ease.
- The protagonist arrives first and the rest are brought out, 40–80ms apart; one section's entrance totals no more than 900ms.

### Scroll-driven narrative (at least one segment required)

It can be first-screen depth, wordmark collapsing into the nav, or a single continuous shot in the middle of the page; rules are in the next section. The protagonist must visibly change during scrolling: scaling, deconstruction, morphing, passing through, or shape relay. A small dot moving along a line or nodes lighting up one by one is only a detail within the main narrative and cannot serve as the main narrative on its own.

### Storyboard

Before building, write a scroll storyboard into the design note, and into the "motion" field of the direction card when there is one: which techniques were chosen and why, how much scroll distance each passage takes, who the hero is, what is in each shot, what moves and in which direction, when text appears. If similar landing pages were broken down while settling the direction, first write what moves in each of their passages, then write your own; if not, write your own directly.

## Parallax and single continuous shot

- **Single continuous shot.** The whole segment is one unbroken shot. One protagonist goes from start to end, which can be a product, a line, a shape, or a character; each step grows into, becomes, or yields the next picture: push in to see detail, pull out to see the whole, turn to see the back, pass through into the next scene.
- **Find the protagonist in the product.** The protagonist is the very thing this product handles, going through its own process during scrolling. If no protagonist belonging only to this product can be found, fall back to the transition techniques below; do not use generic floating geometry.
- **Stop, then speak.** Leave a still moment in each shot, and text appears during the stillness; reading while moving is tiring.
- **Parallax needs real depth.** Use it only where the picture already has near/far layers: foreground objects, midground, distant background; the nearer, the more it moves, with small differences. Body text, buttons, and forms get no parallax; a headline as a graphic layer follows first-screen depth above.
- **Transitions are shots too.** A circle expands from a point and brings out the next section; push into an image, pass through it to reach the next section; the background color slowly shifts between chapters as one reads; a manifesto lights up word by word with scrolling. Use each technique only once per page.
- **Reverse scrolling works too.** Each frame is determined only by scroll position, so scrolling back naturally plays in reverse, and refreshing or jumping to the middle immediately shows the right picture. Do not take over the user's scrolling.
- **Leave an exit.** Give a skip entry before long segments; with reduce motion, lay out each still picture in order as ordinary sections.
- **What code cannot do goes to video.** When the user wants a very strong first-screen animation whose effect only generated video or frame sequences can deliver, such as a character turning around, a product exploding apart or a camera flying through a scene, ask the user for video or frame-sequence media, then wire it in per this file. What CSS, SVG or shaders can do, still do yourself.

## Two modes of scroll interaction

Changes brought by scrolling fall into two modes:

- **Scroll-Driven.** Animation progress maps strictly 1:1 to scroll distance (Scrub). If the user stops, the animation stops; scrolling back plays it in reverse. First-screen depth, single continuous shot, 3D viewpoint changes, and model deconstruction use scroll-driven only; apart from first-screen depth, at most one single continuous shot per page.
- **Scroll-Triggered.** When an element scrolls past the viewport threshold, it triggers an independent animation that plays at its own duration (e.g. card entrance, number counting up). When it finishes is decided by code, not by the scrollbar.
  - **One-way once by default (Once).** After triggering, the style is fixed; scrolling back up does not replay or reset it, and content does not repeatedly fly in or flicker mid-reading.
  - **Reset on Leave.** Only pure-showcase pages with a strong rhythm may reset after fully leaving the viewport, and must not trigger repeatedly at the viewport edge.

## Smooth scrolling and full-screen snapping

- **Smooth scrolling only concerns how smooth scrolling feels; it is not motion.** Libraries like Lenis are used to remove the notch-by-notch jumping of mouse wheels, so scroll-driven animation and parallax run evenly. Admin consoles, dashboards, forms, and long documents do not enable global smooth scrolling, keeping the instant response of native scrolling.
- **Use full-screen snap scrolling (Snap Scroll) with caution.** Hiding the scrollbar and switching a whole screen per swipe only suits specific full-screen showrooms and portfolio covers; ordinary business and long text do not use it.

## Motion library

Scroll motion for landing pages must use a mature motion library; do not hand-write scroll listeners and per-frame calculations:

- **Pages without a framework**: GSAP, with ScrollTrigger for scrolling (`scrub` for scroll-driven, `once` for scroll-triggered, `pin` to pin the stage), SplitText to split headlines, Flip for elements changing position. Use Lenis for smooth scrolling and wire it into GSAP's clock: `lenis.on('scroll', ScrollTrigger.update)`, `gsap.ticker.add((t) => lenis.raf(t * 1000))`, `gsap.ticker.lagSmoothing(0)`. GSAP and its plugins are all free to use.
- **React, Vue, and similar projects**: reuse the project's existing motion library (Motion, GSAP, etc.); if none, add GSAP, and do not hand-write a separate set.
- **Works that must open offline**: put the library files at a pinned version in the work's directory and reference them locally, with no CDN dependency.
- **Reduce motion**: split into two sets with `gsap.matchMedia()`: under reduce, no pinning and no scaling, all sections land directly in place, and the main narrative is laid out as still pictures in order.
- Animate only transform, opacity, and filter. The outer height of the pinned stage is this segment's scroll distance; offscreen animation is paused automatically by the library. Narrow screens may shorten the distance and lower the amplitude, but all the chosen techniques must be kept.

## Checking

Scroll from top to bottom and back, and check each pass: does scrolling back play in reverse, is the picture correct after jumping to the middle and refreshing, does text appear during stillness, are all the chosen techniques present on narrow screens, and with "reduce motion" on, is all content directly readable.
