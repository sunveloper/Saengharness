# Coverage map against external motion sites and major libraries

Main entry: [SKILL.md](../SKILL.md) · Effect library index: [patterns.md](patterns.md).

Aligns the categories and representative effects of **60fps.design**, **React Bits**, **GSAP plugin capabilities**, **Motion (motion.dev)** and **common Codrops interactions** item by item with this skill's effect library.

## Coverage stats

- **Items compared**: 63
- **Already covered**: 46
- **Marked "missing" and added this round**: 13 (13 new runnable cards: 6 scroll narrative cards in the new [patterns-scroll-story.md](patterns-scroll-story.md) and 7 interaction cards added to existing category files)
- **Marked "missing" and explicitly "not included"**: 4 (purely novelty visual decoration, always-on power-hungry WebGL backgrounds or effects that break readability; the table states each reason and a restrained alternative)

## 1. 60fps.design (gestures, patterns, effects, elements)

| Category | Representative effect | Status | Matching card in this skill (file + card) or handling |
| --- | --- | --- | --- |
| Gestures | Pull to Refresh damping and rebound | Covered | [patterns-gesture.md · Pull to refresh](patterns-gesture.md#pull-to-refresh) |
| Gestures | Swipe Actions on list rows | Covered | [patterns-gesture.md · Swipe a list row left to reveal actions](patterns-gesture.md#swipe-a-list-row-left-to-reveal-actions) |
| Gestures | Pinch to Zoom with edge rebound | Covered | [patterns-gesture.md · Pinch-zoom images](patterns-gesture.md#pinch-zoom-image) |
| Gestures | Bottom Sheet Snap with multiple stops | Covered | [patterns-gesture.md · Draggable snapping bottom sheet](patterns-gesture.md#draggable-snapping-bottom-sheet) |
| Gestures | Long Press Menu charging up | Covered | [patterns-gesture.md · Long-press context menu](patterns-gesture.md#long-press-context-menu) |
| Gestures | Edge Swipe Back | Covered | [patterns-gesture.md · Edge back gesture](patterns-gesture.md#edge-back-gesture) |
| Patterns | Onboarding Flow | Covered | [patterns-form.md · Onboarding](patterns-form.md#onboarding) |
| Patterns | Permission Primer | Covered | [patterns-form.md · Permission request](patterns-form.md#permission-request) |
| Patterns | Multi-step Form with validation | Covered | [patterns-form.md · Multi-step form](patterns-form.md#multi-step-form) |
| Patterns | Empty State and first activation | Covered | [patterns-entrance.md · Empty states](patterns-entrance.md#empty-states) |
| Patterns | Success & Receipt after submit/payment | Covered | [patterns-form.md · Submit success](patterns-form.md#submit-success) |
| Patterns | Streak & Milestone motivation | Covered | [patterns-game.md · Streaks](patterns-game.md#streaks), [patterns-game.md · Progress milestones](patterns-game.md#progress-milestones) |
| Patterns | AI Streaming, thinking state and tool cards | Covered | [patterns-ai.md · Streaming reply token by token](patterns-ai.md#streaming-reply-token-by-token), [patterns-ai.md · Thinking](patterns-ai.md#thinking), [patterns-ai.md · Tool-call card expand and collapse](patterns-ai.md#tool-call-card-expand-and-collapse) |
| Effects | Shared Surface Morph inside a component | Covered | [patterns-one-take.md · Search: button grows into an input, then a results panel](patterns-one-take.md#search-button-grows-into-an-input-then-a-results-panel), [patterns-one-take.md · Upload: file block lands as a row, progress bar shrinks to a check](patterns-one-take.md#upload-file-block-lands-as-a-row-progress-bar-shrinks-to-a-check) |
| Effects | Squash & Jelly | Covered | [patterns-delight.md · Squash and stretch](patterns-delight.md#squash-and-stretch), [patterns-delight.md · Jelly settle](patterns-delight.md#jelly-settle) |
| Effects | Blur Fade Reveal | Covered | [patterns-entrance.md · First-screen choreography](patterns-entrance.md#first-screen-choreography), [patterns-text.md · Headline word-by-word reveal](patterns-text.md#headline-word-by-word-reveal) |
| Effects | Shimmer & Glare | Covered | [patterns-delight.md · Sheen sweep](patterns-delight.md#sheen-sweep), [patterns-card.md · Flip card (with sheen)](patterns-card.md#flip-card-with-sheen) |
| Effects | Ripple & Liquid Fill | Covered | [patterns-delight.md · Water ripple (pop)](patterns-delight.md#water-ripple-pop), [patterns-delight.md · Liquid fill](patterns-delight.md#liquid-fill) |
| Elements | Dynamic Island / Expanding Pill | Missing → **added this round** | [patterns-navigation.md · Status pill expand](patterns-navigation.md#status-pill-expand) (two-way clip morph from top-bar pill to action card, built on `morphClip`) |
| Elements | Segmented Control & Tab Bar | Covered | [patterns.md · Sample card: segmented control and tab slider](patterns.md#sample-card-segmented-control-and-tab-slider), [patterns-navigation.md · Bottom tab bar switch](patterns-navigation.md#bottom-tab-bar-switch) |
| Elements | Skeleton to Content | Covered | [patterns-entrance.md · Skeleton to content](patterns-entrance.md#skeleton-to-content) |
| Elements | Command Palette (⌘K) | Covered | [patterns-navigation.md · ⌘K command palette](patterns-navigation.md#k-command-palette) |
| Elements | Mini Player with cover expansion | Covered | [patterns-media.md · Player controls](patterns-media.md#player-controls), [patterns-media.md · Video cover to playback](patterns-media.md#video-cover-to-playback) |

## 2. React Bits (text animations, animations, components, backgrounds)

| Category | Representative effect | Status | Matching card in this skill (file + card) or handling |
| --- | --- | --- | --- |
| Text | Split Text / Blur Text by word or line | Covered | [patterns-text.md · Headline word-by-word reveal](patterns-text.md#headline-word-by-word-reveal), [patterns-entrance.md · Text line by line](patterns-entrance.md#text-line-by-line) |
| Text | Decrypted / Scramble Text | Covered | [patterns-text.md · Character scramble](patterns-text.md#character-scramble-swap) |
| Text | Count Up | Covered | [patterns-text.md · Number counting](patterns-text.md#number-count), [patterns-data.md · Number roll](patterns-data.md#number-roll) |
| Text | Shiny / Gradient Text | Covered | [patterns-text.md · Gradient sheen sweeping once](patterns-text.md#gradient-sheen-sweeps-once) |
| Text | Scroll Reveal Text lit word by word | Missing → **added this round** | [patterns-scroll-story.md · Text revealed by scroll](patterns-scroll-story.md#text-revealed-by-scroll) |
| Text | Rotating Text in a single headline slot | Missing → **added this round** | [patterns-text.md · Keyword rotation](patterns-text.md#keyword-rotation) |
| Text | ASCIIText / TextPressure / FallingText | Missing → **not included** | **Reason**: purely novelty decoration that breaks body readability, cannot be read properly by screen readers, and recomputes a character grid every frame at heavy CPU cost |
| Animations | Magnet | Covered | [patterns-scroll.md · Magnetic buttons](patterns-scroll.md#magnetic-button) |
| Animations | Click Spark | Covered | [patterns-delight.md · Star twinkle](patterns-delight.md#star-twinkle) |
| Animations | Animated Content expand/collapse and enter/exit | Covered | [patterns-transition.md · Expand/collapse](patterns-transition.md#expand-and-collapse) |
| Animations | Pixel Transition / Glitch | Missing → **not included** | **Reason**: expensive canvas pixel reads and writes, easily mistaken for rendering bugs in real business interfaces; [patterns-page.md · Mask transition](patterns-page.md#mask-transition) or `morphClip` are clearer and more restrained |
| Components | Spotlight / Tilted Card | Covered | [patterns-scroll.md · Cursor highlight](patterns-scroll.md#cursor-highlight), [patterns-card.md · Card hover tilt and sheen](patterns-card.md#card-hover-tilt-and-sheen) |
| Components | Stack / Carousel | Covered | [patterns-card.md · Card stack swipe away](patterns-card.md#card-stack-swipe-away), [patterns-card.md · Ring carousel](patterns-card.md#ring-carousel) |
| Components | Dock with magnetic magnification | Missing → **added this round** | [patterns-navigation.md · Magnetic icon dock](patterns-navigation.md#magnetic-icon-dock) |
| Components | Expanding Panels / Squeeze Carousel | Missing → **added this round** | [patterns-card.md · Accordion horizontal cards](patterns-card.md#accordion-horizontal-cards) |
| Backgrounds | Aurora / Gradient Mesh, restrained | Covered | [patterns-ambient.md · Aurora bands](patterns-ambient.md#aurora-bands), [patterns-ambient.md · Restrained fluid gradient background](patterns-ambient.md#restrained-fluid-gradient-background) |
| Backgrounds | Film Grain | Covered | [patterns-ambient.md · Grain texture](patterns-ambient.md#grain-texture) |
| Backgrounds | LiquidChrome / Hyperspeed / LetterGlitch full-screen WebGL | Missing → **not included** | **Reason**: always-on full-screen WebGL shaders keep the GPU saturated, badly hurt foreground text contrast and heat devices into dropped frames, violating this skill's "quiet backgrounds, at most one state loop" rule |

## 3. GSAP plugin capabilities

| Plugin and capability | Representative effect | Status | Matching card in this skill (file + card) or handling |
| --- | --- | --- | --- |
| ScrollTrigger (pin and scrub) | Sticky stage pin (`pin`) + 1:1 scroll progress scrub (`scrub`) | Missing → **added this round** | [patterns-scroll-story.md · Pinned segments](patterns-scroll-story.md#pinned-segments) (with [patterns-one-take.md · Scroll-driven shopping one take](patterns-one-take.md#scroll-driven-shopping-one-take)) |
| ScrollTrigger (horizontal scrub) | Vertical scroll drives a horizontal gallery | Missing → **added this round** | [patterns-scroll-story.md · Horizontal scroll](patterns-scroll-story.md#horizontal-scroll) |
| ScrollTrigger (`batch`) | Staggered batch entrance of the first screen or key chapters | Covered | [patterns-entrance.md · First-screen choreography](patterns-entrance.md#first-screen-choreography), [patterns-scroll.md · Scroll-driven chapters](patterns-scroll.md#scroll-driven-chapters) |
| Flip | Cross-container layout measurement, shared-element morph and reorder fill-in | Covered | [patterns-transition.md · List add/remove and reorder](patterns-transition.md#list-add-remove-and-reorder), [patterns-one-take.md · Click-driven list to detail to full screen](patterns-one-take.md#click-driven-list-to-detail-to-fullscreen), [patterns-scroll-story.md · Grid expansion](patterns-scroll-story.md#grid-expand) |
| SplitText | Word/line mask rise and staggered reveal | Covered | [patterns-text.md · Headline word-by-word reveal](patterns-text.md#headline-word-by-word-reveal), [patterns-entrance.md · Text line by line](patterns-entrance.md#text-line-by-line) |
| MorphSVG | Continuous morph of SVG icons and paths | Covered | [patterns-transition.md · Icon morph](patterns-transition.md#icon-morph), [patterns-delight.md · Sun turns into moon](patterns-delight.md#sun-turns-into-moon) |
| DrawSVG | Drawing SVG polylines and ring strokes (`stroke-dashoffset`) | Covered | [patterns-data.md · Chart first draw](patterns-data.md#chart-first-draw), [patterns-data.md · Progress ring](patterns-data.md#progress-ring) |
| MotionPath | Element flies along an arc into a target slot | Covered | [patterns-delight.md · Swallow (shopping bag)](patterns-delight.md#swallow-shopping-bag), [patterns-delight.md · Paper plane flies off](patterns-delight.md#paper-plane-flies-off) |
| Draggable and inertia | Follow-the-finger drag, inertial glide after release and multi-stop resting | Covered | [patterns-scroll.md · Drag inertia](patterns-scroll.md#drag-inertia), [patterns-gesture.md · Draggable snapping bottom sheet](patterns-gesture.md#draggable-snapping-bottom-sheet) |
| Observer | Merging wheel/trackpad inertia sequences into "one step per gesture" switching | Missing → **added this round** | [patterns-scroll.md · Stepped wheel switching](patterns-scroll.md#stepped-wheel-switch) |

## 4. Motion (motion.dev) examples

| Category | Representative effect | Status | Matching card in this skill (file + card) or handling |
| --- | --- | --- | --- |
| `layout` animation | List add/remove fill-in, automatic container size transitions | Covered | [patterns-transition.md · List add/remove and reorder](patterns-transition.md#list-add-remove-and-reorder), [patterns-transition.md · Expand/collapse](patterns-transition.md#expand-and-collapse) |
| Shared element (`layoutId`) | Tab slider moving, list item enlarging into detail | Covered | [patterns.md · Sample card: segmented control and tab slider](patterns.md#sample-card-segmented-control-and-tab-slider), [patterns-page.md · List to detail](patterns-page.md#list-to-detail) |
| Gestures | Press scale (`whileTap`), hover lift (`whileHover`), drag pick-up (`drag`) | Covered | [patterns-feedback.md · Press](patterns-feedback.md#press), [patterns-feedback.md · Drag pick-up](patterns-feedback.md#drag-pick-up) |
| Scroll-linked (frame-sequence scrub) | `useScroll` drives canvas frame sequences and hardware exploded views | Missing → **added this round** | [patterns-scroll-story.md · Image sequence](patterns-scroll-story.md#image-sequence) |
| Scroll-linked (multi-layer depth) | `useScroll` + `useTransform` drive the wordmark tucking into the nav and far/mid/near depth | Missing → **added this round** | [patterns-scroll-story.md · Parallax layers](patterns-scroll-story.md#parallax-layers) (with [patterns-scroll.md · Restrained parallax](patterns-scroll.md#restrained-parallax)) |
| `AnimatePresence` | Conditionally rendered overlay entrance and accelerated exit (`60–70%` duration) | Covered | [patterns-transition.md · Modal dialog](patterns-transition.md#modal-dialog), [patterns-transition.md · Bottom sheets and drawers](patterns-transition.md#bottom-sheets-and-drawers), [patterns-transition.md · Toast](patterns-transition.md#toast) |

## 5. Common Codrops interactions

| Category | Representative effect | Status | Matching card in this skill (file + card) or handling |
| --- | --- | --- | --- |
| Image hover distortion | WebGL displacement-map liquefy and RGB split (Displacement Hover) | Missing → **not included** | **Reason**: relies on WebGL displacement maps and fragment shaders, heavy in asset size and GPU memory and prone to stealing the show; real product sites use [patterns-entrance.md · Image reveal](patterns-entrance.md#image-reveal) or [patterns-card.md · Card hover tilt and sheen](patterns-card.md#card-hover-tilt-and-sheen) instead |
| Text reveal | Line-height mask rise and word-by-word lighting with scroll | Covered / **added** | [patterns-entrance.md · Text line by line](patterns-entrance.md#text-line-by-line), [patterns-scroll-story.md · Text revealed by scroll](patterns-scroll-story.md#text-revealed-by-scroll) |
| Cursor follow | Floating preview image following hovered links in a compact list (Hover Link Preview) | Missing → **added this round** | [patterns-scroll.md · Hover link floating preview](patterns-scroll.md#hover-link-floating-preview) (cursor highlight on cards in [patterns-scroll.md · Cursor highlight](patterns-scroll.md#cursor-highlight)) |
| Page transitions | Curtain mask sweep, same-page and cross-page View Transitions | Covered | [patterns-page.md · Same-page view transition](patterns-page.md#same-page-view-transition), [patterns-page.md · Cross-page view transition](patterns-page.md#cross-page-view-transition), [patterns-page.md · Mask transition](patterns-page.md#mask-transition) |
| Grid expansion | Gallery grid item expands via FLIP into a main-stage detail (Grid Expansion) | Missing → **added this round** | [patterns-scroll-story.md · Grid expansion](patterns-scroll-story.md#grid-expand) |
| Infinite canvas | 2D free pan, damped glide and focus zoom (Infinite Canvas) | Missing → **added this round** | [patterns-gesture.md · 2D canvas pan and zoom](patterns-gesture.md#2d-canvas-drag-and-zoom) |
