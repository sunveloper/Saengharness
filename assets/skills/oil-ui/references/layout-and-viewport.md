# Layout and viewport

## Exact reproduction

First note the viewport size the reference image corresponds to, or its known pixel size, the full extent of the picture, and which areas are fixed in place. The pixel count of an image is not the viewport size, e.g. a 2x image must be divided by 2; when it can't be determined, state what you assumed.

Match the horizontal column-width ratios, alignment axes, palette and type-size contrast of the main areas; set the overall composition, character and type hierarchy first, then handle borders, shadows and details; a reproduction task does not branch into new styles.

Reference images (especially full-page long images or design sketches) often compress the vertical whitespace between sections, and small text may carry garbled pseudo-text or placeholder words. When implementing as real code, **do not trace vertical pixel coordinates one to one**: let the top and bottom padding of each long-page module stretch naturally with real web breathing room (e.g. desktop sections `padding-block: clamp(88px, 9vw, 136px)`); remove the outer window decoration frame from workbenches and keep comfortable card padding; rewrite copy fluently in the language the product addresses its users in, keeping the original type-size hierarchy and rhythm, and clear the garbled pseudo-text and stiff placeholder words from the reference. After each round of changes, compare composition and detail by viewing real viewport screenshots next to the reference directly; do not use the screenshot tool's `--compare` for a pixel-grid diff; fill in narrow screens and necessary interaction states.

## Responsive and verification focus

The device range follows product facts: when the task is explicitly single-device or a fixed viewport, verify only the specified range; otherwise first operate in the main viewport through to the main result, then look at the main states in a representative viewport on the other end, actually read the body text, and confirm the main action is visible and clickable. Walk the same flow on both ends only when both must complete it; never repeat the whole path by default. Check text, overflow and covering; fix problems in the original viewport and re-check; never add screenshots in place of a fix.

Then add one most complex or most dangerous state: from the longest content, empty content, error and recovery, and the states this change touches, pick the one most likely to break reading or the main operation. If a representative state already includes it, do not capture evidence twice. Unless the task or a specialty spec explicitly requires it, do not expand an all-languages × all-pages × all-states matrix; when a language, page or state really changes the layout or operation result, add only the highest-risk one to the extra checks.

Typical widths the project explicitly supports are still checked per the project's requirements; beyond that, add the matching viewport or continuous operation only when one of the risks below exists; stop expanding once it passes:

- **Canvas / gestures**: actually draw, drag or touch once; check the canvas is not empty, coordinates follow the hand, and gestures do not lock the page by accident.
- **Complex multi-column**: on a narrow screen check the reading and operation order after reflow, and that each column is still readable and scrollable.
- **Dialogs / virtual keyboard**: on a phone focus an input and bring up the keyboard; check focus, how to close, and that the main action is visible and clickable; then check viewport height changes and safe margins; the keyboard or fixed bars must not cover the main action.
- **Multi-screen app**: walk at least two screens along the main navigation and go back; check the current position and the state after returning are right and the main action still works.
- **Scrolling inside a shell**: scroll the page and the inner container separately; confirm scrolling lands in the area that should scroll, with no double scrollbars or freezing.
- **Special viewports**: add the matching viewport only when a user-specified size, orientation change, safe area, zoom or dynamic height affects the result; after zooming or reflow, reading and operation order must stay clear.
