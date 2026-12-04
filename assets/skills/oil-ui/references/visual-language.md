# Visual Language

## Contents

- [From whole to part](#from-whole-to-part)
- [Focus and space](#focus-and-space)
- [Type and content](#type-and-content) (including [Readability is a delivery bar](#readability-is-a-delivery-bar))
- [Color and surface](#color-and-surface)
- [Controls and icons](#controls-and-icons)

## From whole to part

Look first at the focus of information, the composition and the density of content, then adjust space, typesetting, color and detail. If an earlier step already solved the problem, do not pile on styling just to look diligent.

Use the project's existing visual variables, components and references when you can. Without an existing standard, define only the few type, color and spacing values needed right now; do not invent a whole design system out of thin air.

Every change must be explainable: which visible element has the problem, which relationship it is wrong in, how you plan to adjust it, and what should be better once adjusted. Reading the source can prove styles are inconsistent; it cannot prove the screen got better.

## Focus and space

- Every region must let people recognize the most important piece of information or action at a glance; the rest recedes through smaller type, lighter weight, lower contrast or an edge position; do not let several kinds of emphasis compete for attention at once.
- Use the same spacing for the same relationship: tighter within a group, looser between groups.
- Whitespace is for grouping, highlighting and controlling rhythm. Tool interfaces do not cut necessary information just to look spacious, and brand pages need not fill the first screen.
- Asymmetric layouts, graphics that cross the boundary and very large type can all express the chosen direction, but locally things must align and the reading order must be clear; do not "fix" an asymmetry that was made on purpose.
- How regions are arranged is the parent layout's job; a component manages only the space inside itself. Do not let several layers of styles each add the same distance again.
- Do not duplicate dividers and borders. Each line does one job: do not stack double lines at one separation, or a single line plus a frame; do not add a line where whitespace already separates; do not draw lines at every level. Line weight corresponds to level, e.g. thick lines divide the layout and thin lines divide columns, consistent across the page. When the line itself is part of the style, keep it as is and delete only the duplicates.

## Type and content

- By default use at most two type families on the whole page (e.g. one for display and one for body, or one family with weight carrying the hierarchy; add code and tabular digits as needed). Split text into roles: headline, body, supporting info, labels and data; fix each role's style, and keep the differences between levels large enough; decide line breaks and space by the real content length.
- Check glyphs, weights and fallback fonts in the product's actual language. English samples looking good does not mean the Chinese will hold up; for mixed Chinese-English text, check whether baselines align and whether the two scripts look equally heavy.
- Body line length and line height are set by what reads comfortably; a dense table is for scanning and comparing, so do not copy the typesetting of an article. Use tabular (monospaced) figures for numbers that need vertical comparison or scroll changes; for standalone large figures and centered amount inputs, choose by what the glyphs look like.
- Do not crop important names and descriptions with a fixed height. When truncation is truly needed, leave an entry point to see the full content, and do not let similar names become indistinguishable after truncation.
- Write the concrete product content first, then tune the layout. A button says what will happen when pressed; when explaining what is good about the product, write real uses, and do not fill the layout with empty slogans, invented endorsements or meaningless English.

### Readability is a delivery bar

Judge font size and line height in a real viewport, with the actual fonts, at 100% reading size; a thumbnail can only be used to judge composition. Chinese body text on reading-oriented pages usually starts at 16–18px, product-interface body at 14–16px, and high-density tools used long hours every day can go to 13–14px; unitless body line height 1.6–1.75; action text usually 14–16px. These are starting points, not hard rules across products. Do not create "refinement" with 9–12px captions, low-contrast thin text or compressed line height. When there is too much information, delete redundancy, adjust hierarchy or re-layout first.

Multi-line CJK headings usually start with a line height of 1.2–1.35, checked against the real glyphs. Do not copy the extremely tight line height of English all-caps posters, do not fix a heading's height to a single line, and do not squeeze the content that follows with negative margins. When display type truly needs to be tighter, you must have looked at the actual wrapping in every supported viewport and confirmed the glyphs do not collide.

Control CJK line breaks actively: `text-wrap: pretty` or `balance` can only reduce orphan characters, not eliminate them. Wrap numbers with units (38 seconds, 47 minutes) and unsplittable short words (a two-character word such as "will not") in no-wrap; break short paragraphs such as first-screen descriptions and margin notes by hand, by meaning. One or two characters left at the end of a line, or a word split across two lines, are both defects.

**Narrow display type (Condensed / Compressed)**: use only for display headings and very short numbered labels; it sacrifices horizontal recognizability, so body text and long reading use regular-width fonts.

For acceptance, check long headings, two to three lines of body, mixed Chinese-English text, numbers with units and font fallback; on narrow screens and after zoomed reading, check line spacing, the blocks above and below, and the inside of buttons. Overlapping text, truncated key information, or text pressed by an adjacent region means unfinished. Fix line height, content-driven height and container flex first, and only then consider reducing the font size.

### Sample data must look real

Sample data exposes the template feel even when the visual layer is already good. Avoid: round-number metrics (1,000 users, +10%), "Zhang San, Li Si" and sample companies, every entry being "2 hours ago", placeholder text reading "Title" and "Description", and "Learn more" and "Get started now" repeated across the page. Real data is untidy: 1,238 users, +1.83%; times like "just now", "yesterday 16:12", "March 14"; names long and short, which also verifies the typesetting of long names. Buttons say concrete actions, such as "Save draft" and "Send Tuesday". When a page has many demos (component catalog, template library, feature showcase), have them share one concrete fictional scene: the same product, the same people, the same set of files and numbers, with the demos echoing each other; this is far more believable than each inventing its own "sample title"; do not treat library names or the tech stack as demo content.

## Color and surface

Every color has a fixed use: text, background, action, selection or status. Brand color and status colors can coexist, but important states cannot be distinguished by color alone.

Borders, shadows, materials and gradients must match the direction and actually help: separating levels, bringing out atmosphere, or letting people recognize the brand. Purple, rounded corners and gradients are none of them banned; what goes wrong is repeating them everywhere without reason, failing to tell primary from secondary, or not suiting the task.

Do not give every ordinary card a different accent color, thick border and heavy shadow. Nested outlines must agree with the container outside.

Surface levels can be told apart by shifts in color temperature and hue, not only by light and dark. For how to choose the palette, see "Set the color" in [Design direction](design-direction.md); this section covers only how colors are used.

Take textures according to how complete the tone is, and do not mix them:
- The refined end: tight tolerances, fine layering; find the concrete means within this direction.
- The rough end: traces left by handwork and print; find them within this direction; do not apply a fixed set of props.

**Monochrome and two-color systems**: besides several levels of neutral gray plus one accent color, a whole page may also use just one main color and one base color, with secondary information, borders and disabled states all derived from the main color by opacity or by mixing with the base color.

**Alternating positive and inverted blocks**: the sections of a long page may switch directly with hard edges between light text on a dark base and dark text on a light base, with no gradient transition, forming clear paragraph pauses.

On the actual background, check whether text, control boundaries, focus and selected states are clearly visible; especially when the background is an image, translucent or moving. If the project already has accessibility requirements, follow them; reading content and doing basic operations should never make people guess.

## Controls and icons

When generic icons are needed, choose one mature icon library by default; in existing projects prefer the installed one. Unify visual size, stroke width and alignment with text; never mix characters, emoji and icons of different styles as navigation or action markers; punctuation in text and arrows that carry meaning do not therefore become icons that must be replaced. Treat brand-specific assets by their real identity; never force an icon onto every heading, nor add decorative emoji or small eyebrows that add no information.

Things that can be clicked must look clickable, and clicking must give feedback. Default, pressed, focused, selected, disabled and processing mean different things and must look different; an entry that appears only on mouse hover must also be reachable by touch and keyboard. When state changes, the click area does not grow or shrink and does not shove the neighboring layout.

Controls are one grammar: corner radius, stroke, weight, shadow, press offset, how selection is shown and state icons follow one logic across buttons, inputs, tags, switches and empty states. A component library provides base structure and interaction; still tune type size, spacing, color and density to the design system, keeping semantics and accessible behavior. The direction runs not only through the whole page but through every control; swapping only the component library's primary color cannot replace these design decisions.

Unfamiliar icons get visible text; icon-only buttons still need an accessible name. Arrow symbols carry meaning: ↗ means opening a new page or external link; in-place actions such as submit or check do not use it. Static labels and decoration must not pose as buttons; do not wrap every plain status, category or short note in a pill badge; inline buttons must not trigger the outer card's action by mistake.

### Icon libraries converge too

The model's default is Lucide or Heroicons: 24px, 2px stroke, round caps. The libraries are fine; the problem is every direction using the same set placed the same way. Icons are part of the direction just like typefaces: when settling the direction, state which set, what weight and caps, or use none at all.

| Mood of the direction | Consider | Traits |
| --- | --- | --- |
| Refined, editorial, luxury | Phosphor Thin or Light, Iconoir | Fine strokes, paired with a thin-weight serif or sans-serif |
| Industrial, instrument, enterprise tools | Carbon, Material Symbols Sharp, Radix Icons | Square caps, strict grid; Radix is designed for compact 15px interfaces |
| Friendly, rounded, consumer | Phosphor Fill or Duotone, MingCute | Rounded caps, solid or two-tone |
| Chinese-language products needing many business icons | IconPark, Remix Icon | Wide coverage; IconPark can adjust stroke weight, caps and theme |
| Need to adjust weight and fill continuously | Material Symbols | Variable font; fill, weight and optical size all adjust continuously |
| Pixel, games, retro | Pixelarticons | Pixel grid |
| Brand logos | Simple Icons | Vector shapes of each brand's logo |

With Iconify you can fetch a single SVG by name from most of the libraries above.

- **Use only one set per product.** When filling a gap, pick icons with consistent stroke, caps and corner radius, and unify them to the same canvas size and stroke width.
- **Weight follows font weight.** Icon stroke should be close to the stroke thickness of body text at the same size: thin type pairs with 1–1.5px, bold black-weight type with 2px and above or solid. Icon size is about 1–1.25 times the font size, aligned to the text by visual center, not by the bounding box.
- **Skip them where you can.** Editorial directions often use the characters themselves: → ↗ ※ §, numbers, abbreviations. Use icons only where they speed up recognition.
- **Hand-draw brand moments.** At a few spots such as core actions and empty states, you may draw dedicated line icons or small illustrations in the direction's own line language; generic actions still use the library. Main visuals such as characters, props and scenes do not rely on hand-drawn SVG; see [Media](media.md).
- **Inline in small samples.** A self-contained small sample inlines only the SVGs it uses, and does not reference icon fonts or a CDN. An existing project keeps its existing library; switching libraries counts as a redesign.
- **Check licenses.** Most are MIT, Apache or ISC; SF Symbols may only be used in Apple-platform interfaces, not on the web; libraries requiring attribution must be attributed as required.
