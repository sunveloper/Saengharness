# Image ideation and reproduction calibration

Back to the [main entry](../SKILL.md). First use image generation to explore or lock the interface's composition, proportions, whitespace and color relations, then turn the design image, as the visual baseline, into runnable responsive code or wire it into an existing project. Visual quality and business completeness are accepted separately; complete content and tidy alignment never substitute for a design that holds.

## Contents

- [When to check image generation and let the user choose](#when-to-check-image-generation-and-let-the-user-choose)
- [Reference image strategy and component/media boundaries](#reference-image-strategy-and-componentmedia-boundaries)
- [Visual ideation, viewport proportions and prompt organization](#visual-ideation-viewport-proportions-and-prompt-organization)
- [Full landing pages and segmented long images](#full-landing-pages-and-segmented-long-images)
- [Checking, measuring and responsive implementation](#checking-measuring-and-responsive-implementation)

## When to check image generation and let the user choose

For a new interface, multi-direction visual exploration or an existing-interface redesign, check per the [main entry](../SKILL.md#1-explore-and-converge-on-a-direction) whether the host has native image generation. Use only image services the task already authorized; never connect a paid service on your own. When none is available, take the code path silently: no error, no request for keys.

When it is available and the user did not say whether to generate images first, merge the direction proposal and the three options below into the **single confirmation** of the whole run:

1. **(Recommended) Generate a UI design draft for this proposal first, then complete the responsive code implementation**
2. **Skip image generation and implement the interface in code directly per this proposal**
3. **Generate the UI design draft only (no code yet)**

After option 1, run image generation, code and real-screen verification in one go without pausing again; follow the image tool's own input rules for prompts and reference images (written `--ref` below; use the host tool's equivalent field). See also [Media](media.md#reuse-generate-or-hand-it-to-code).

## Reference image strategy and component/media boundaries

First tell apart borrowing a style, keeping a fixed frame, and exact reproduction. A style reference extracts business focus, type contrast, whitespace, proportion and image use, and reorganizes content for the current business; never copy unrelated marketing modules or portfolio display frames.

| Reference use | How to use it |
| --- | --- |
| Free exploration | Works with no reference; choose the visual direction from the task and domain entry |
| Keep only the navigation, sidebar or existing page frame | First capture the current page's real screen with `shoot.mjs` from [Tools](tools.md) and pass it as the reference image (`--ref`), stating the fixed area and the areas allowed to change |
| Borrow a style | Pass the actual reference image, stating the design relations borrowed and the content allowed to change; without actually passing an image it may only be called a text-distilled reference |
| Exact reproduction | The full screenshot is for measuring and overall comparison; send the matching image to the image tool only when media really must be redrawn |

Settle component and media boundaries before generating or implementing:

- **Code handles**: layout, text, controls, ordinary icons and dynamic charts are implemented in code; body text, data labels and actions stay editable.
- **Separate media handle**: photography, original illustration and special brand visuals use separate media in clear containers. Prefer reusing original media, project assets and clean crops of sufficient quality; generate or redraw only when missing or substandard; never redraw brand marks by default.

## Visual ideation, viewport proportions and prompt organization

First understand the user's browsing and operation order, settle the visual approach with the chosen domain entry, then organize content:

| Interface | Design focus |
| --- | --- |
| Brand sites and persuasion pages | The relation between the main visual and text, rhythm across sections and consistent brand expression |
| Back offices and product workspaces | Core judgments and operations stand out; main analysis, supporting metrics, to-dos and records carry different weights; character comes from information organization and component detail |
| Mobile products | Content, navigation and main action in proper proportion; clear type and state hierarchy even in small space |
| Games and play interfaces | The world enters the interface through illustration, color and icons; tasks, numbers and controls stay readable and operable |

Show data as tables or charts, use stable lists for browsing objects of one kind repeatedly, and place things side by side only when they need comparing. Never treat "sidebar + metric cards + line chart + table" as the default answer, and never ban reasonable components just to avoid the template. Purposeful size contrast, asymmetry, offset, overlap and special cropping are allowed; state how they are implemented through layout, masks, type or separate media, and how narrow screens handle them.

### Separate the logical viewport from output pixels (the short-prompt rule for workspaces and quick sketches)

Record the logical viewport, document height and generated pixels separately:

- A mobile `390×844` logical viewport may generate a `1024×1536` image, but the image's `1024` px width is not the phone layout width; the thousands of pixels of a desktop long page are not the desktop viewport height either.
- **Back-office workbenches, SaaS consoles, standalone component modules and low-cost single sketches** follow the "45–65 word rule" and the `85 : 10 : 5` color ratio below (note: multi-screen brand landing pages that need strong art direction do not squeeze 4 screens into 50 words; generate them screen by screen per the next section):
  1. **Control length (45–65 words, 2–3 sentences)**: define only "structural relations, proportion and whitespace, the range of color roles and graphic components"; no long line-by-line wireframe spec; give natural layout and composition back to the model.
  2. **No quoted copy or external brand pairings**: listing a dozen headings or exact numbers in the prompt forces the model to enlarge global type and containers about 1.5× to draw every character clearly; naming real external brand pairings very easily draws wrong icons. At the image stage write only the domain and interface language (`<interface language> interface for <product domain>`, e.g. `English`) and generic icon constraints (`clean abstract icons, no third-party brand logos`); real business copy and real identity media come at the code stage.
  3. **Lock crispness with "small-scale chassis + generous whitespace"**: always state `delicate small-scale desktop proportions, petite typography, and generous open whitespace`. Never use `oversized`, `giant` or `thick` (they also enlarge the sidebar and buttons), nor a mechanical "50% whitespace per card" (it produces uniform hollow white boxes).
  4. **Do not hard-code color values; mix colors by "inherit the existing" or the range rule "achromatic skeleton + low-value deep anchor + single-peak highlight"**:
     - **Why do generated images often lack a modern premium feel?** When the prompt does not separate "interface skeleton color" from "data focus color", the model paints the navigation, primary button, whole rows of chart bars and the status bar in one saturated bright color, and it instantly turns into a traditional report.
     - **Existing projects (an existing interface, design system or given brand color)**: use the project's real background, primary and secondary colors directly (pass a current screenshot with `--ref`), and organize new content only with the proportions below.
     - **New projects (no given brand color): color range and ratio (85 : 10 : 5)**:
       - **80–85% achromatic canvas and interaction skeleton**: light mode picks from **high-value, very low-chroma pure white or slightly cool/warm light neutrals** (dark mode from very low-value deep charcoal/dark-rock ranges); global navigation selected states, primary action buttons and non-core baseline items in charts (historical comparison bars, background tracks, secondary segments) are all carried by **matte black/charcoal and soft neutral light gray (or hatched gray)** (`matte-black active controls and soft neutral-gray inactive elements`).
       - **10–15% one low-value deep anchor**: the whole image has **only 1 high-contrast visual center** (one focus card, a separate tool/wallet panel on the right, or a bottom log drawer). The hue is free by industry and product character, but its value must sit in a **calm dark band** (e.g. matte obsidian black, or low-value, low-fluorescence deep forest green, deep sea teal, deep indigo, dark wine red, deep rock gray); never a full-width saturated bright banner.
       - **5% single-point signal highlight**: in a row of gray chart bars, segment bars or status pills, **light up only the 1 most critical peak bar or a few focus pills** (hue chosen from modern accents that echo the deep anchor or form a restrained warm/cool or light/dark contrast); all other items of the same level fall back to light gray or hatched gray.
  5. **Replace dry big tables and thin line charts with "2–3 concrete graphic micro-components"**: pick 2–3 graphic components from the slots below by the page's real data relations; no need to stick to a Bento grid.

### Generic fill-in prompt template and open slot guide

When writing an image prompt, assemble it with this **5-slot fill-in template** (keep the whole paragraph to 45–65 words, fill each slot flexibly within its range for the product, never copy fixed palettes or fixed components):

```text
<1. tone and page form> UI design (<output size, e.g. 1536x1024>) inside a clean rounded desktop window, <interface language> interface for <short product domain>. Delicate small-scale desktop proportions, petite typography, and generous open whitespace. <2. canvas background range and achromatic control skeleton> with <3. navigation and main layout structure>, anchored by <4. one low-value deep anchor and a 5% single-point highlight (chosen within range by product character, or the existing brand color)>, featuring <5. 2–3 graphic micro-components matching the business (non-core items stay light gray or hatched)>, clean abstract icons, no third-party brand logos.
```

| Slot | Range and insight (no single fixed package) | English phrasing and options |
| --- | --- | --- |
| **1. `<tone and page form>`** | Set the tone by the page's real role; a full landing-page long image must say "desktop vertical long image from top bar to footer" so it is not drawn as a phone screen or poster | Workbench and data dashboard: `Sleek, high-craft SaaS dashboard` / `Crisp modern analytics workspace`<br>Developer and diagnostic tools: `Minimal, precision developer workbench`<br>Brand site first screen: `High-taste modern landing page hero`<br>Full desktop landing-page long image (`1024x1536`): `Full-length desktop landing page UI design (1024x1536 vertical scroll view from top navbar to footer)`<br>Standalone module: `Focused UI component module` |
| **2. `<canvas background range and achromatic skeleton>`** | **New projects** choose by product character among low-chroma backgrounds such as pure white, warm linen paper white, cool stone white or deep charcoal/obsidian black, and state **matte black/charcoal interactive controls + neutral light gray supporting elements**; **existing projects** fill in their existing background and visual tokens | New light / editorial background range: `Spacious <pure-white / warm archival paper / cool stone-white / soft sand-linen> canvas with matte-black active controls and soft neutral-gray secondary elements`<br>New dark / cinematic background range: `Deep <obsidian / carbon-slate / matte-espresso> canvas with subtle hairline borders and muted gray secondary elements`<br>Inherit an existing project: `Existing <existing background description> canvas preserving the project's <existing primary/secondary colors and component traits> visual tokens` |
| **3. `<navigation and main layout structure>`** | Workspaces choose the structure by browsing order, no default Bento card wall; landing pages choose the first-screen skeleton and cross-screen rhythm per [Persuasion skeletons](direction-persuasion.md), no default half-and-half split | Workspace structures: `a slim icon rail and open analytical workspace` / `a compact left sidebar and asymmetric modules` / `a narrow left queue and continuous right inspection stage` / `an unboxed flow structured by 1px hairline dividers`<br>Varied landing first screens and cross-screen structures: `centered sculptural hero object with generous surrounding space` / `full-bleed editorial visual stage with overlaid display typography` / `oversized architectural typography spanning the grid` / `product interface or tactile instrument as the hero stage`, continuing down into `staggered editorial narrative flow, frameless spec list, and signature closing CTA carrier with footer` |
| **4. `<one deep anchor and single-point highlight range>`** | The whole image has **only 1** deep center (matte black or a **low-value rich dark block/main-visual carrier** fitting the product character), paired with a **5% single-peak/single-point accent**; or use the existing brand color directly | One deep focus card / main-visual carrier: `a single <matte-obsidian / deep low-value tone fitting the domain> spotlight card (or hero showcase stage) and subtle <contrasting or tonal modern accent> pills`<br>Separate right panel + single highlighted bar: `a sleek dark-charcoal <virtual card / inspector> panel and a single <modern accent hue> highlighted peak column`<br>Deep full-width accent section (long pages): `one deep <low-value domain hue> contrast section anchoring the vertical rhythm, with a single <accent hue> primary CTA pill`<br>Inherit the existing brand color: `one <existing brand primary description> focal card with restrained matching highlights` |
| **5. `<2–3 graphic micro-components>`** | Pick 2–3 by the questions the page must answer; non-core chart items in workspaces fall back to light gray or hatched gray; landing pages use real samples, diagrams or bespoke carriers fitting the category | Workspace data components: `one refined primary figure with muted gray decimals` / `vertical pill-shaped capsule charts where most bars are soft diagonal-hatched gray and only one peak bar is highlighted` / `a horizontal segmented capsule bar` / `a circular tick-marked radial dial` / `a clean visual node routing flow` / `compact aligned rows with subtle status pills`<br>Landing narrative and proof components: `staggered editorial photography and anatomical diagram callouts` / `frameless hairline specification ledger` / `tactile interactive product micro-cards or audio/hardware controls` / `a signature closing CTA block drawn from the product's own world, with a footer in the same visual language` |

- Analogies describe the experience or the way things are organized, not a pile of style names. If "magazine" or "lifestyle" brings in unrelated still lifes, paper texture or slogans, remove the ambiguity instead of piling on modifiers.
- Break reference typefaces into letterform, weight, proportion and spacing; do not translate a typeface category literally into an unrelated script style. With no existing spec, choose a few self-consistent rules; never fix one palette, material or typeface as a package for every product.
- **Partial redesign or new pages in an existing project**:
  - **No reference image (new page continuing the existing brand spec)**: fill slots 2 and 4 of the template above with the project's real background and brand primary color.
  - **Existing screenshot passed with `--ref` (edit mode)**: start with an explicit change instruction: `Keep the reference image's exact <sidebar/top bar and small-scale spec to keep> and <existing primary/secondary palette> palette, but completely replace <target area> with a new <interface language> subpage for <new page domain>. Feature <slot 4 anchor> and <slot 5 graphic micro-components>, clean abstract icons, no third-party brand logos.`

Hidden interactions and other states stay in the design note; they need not all be drawn into one image.

## Full landing pages and segmented long images

A full desktop landing page keeps the desktop content width and extends down to the footer; narrow the scope only when the user explicitly wants only the first screen or a single section. **A vertical long image (`1024x1536`) is the vertical scroll overview of a complete desktop web page, never a mobile app page, and never all modules squeezed into one vertical poster or a stock SaaS card wall.**

1. **First set the product character, the first-screen skeleton and a 4-part vertical rhythm**:
   - Choose a **first-screen composition** matching the product per [Persuasion skeletons](direction-persuasion.md) (e.g. a centered object/real sample, full-bleed image with type over it, the screen as interface/instrument/hardware, giant type across columns, Swiss grid collage, text left with close-up right); different products never repeat the same first-screen formula.
   - Arrange **about 4 vertical sections** from the top bar to the footer; derive what each section looks like from this product's content and direction; two adjacent screens never share one composition; the closing action area and footer do not fall back to a default form.
2. **Formal multi-screen landing pages prefer "one `1536×1024` per screen + star `--ref`"; a single `1024×1536` is only a low-cost quick sketch**:
   - **Formal multi-screen landing page (recommended)**: generate one `--size 1536x1024` landscape image per module, so a single vertical image does not blur the tiny UI. First generate and accept the first screen (`M1`), locking the brand mark, type tracks, button radius, color gamut and left/right content width; when generating `M2`, `M3`, `M4` and every later screen, **pass the same `M1` directly as `--ref` (star reference)**; never chain `M1 → M2 → M3` (typefaces and color temperature drift). Each prompt states which sections this screen holds, whether it includes the navigation or footer, forbids repeating the top bar, and makes sure two adjacent screens do not repeat the same horizon composition.
   - **Low-cost full-page quick sketch**: only for quickly validating the overall structure, a very tight budget, or when only an overview sketch is wanted, generate once on a single vertical canvas (`--size 1024x1536`), stating at the start of the prompt `Full-length desktop landing page UI design (1024x1536 vertical scroll view from top navbar to footer), wide desktop layout proportions, NOT a mobile screen`, and locking `delicate small-scale desktop proportions, petite body typography contrasted with expressive display headlines, generous open whitespace`.

## Checking, measuring and responsive implementation

After generating, actually open the image and check, at the target logical viewport scale, scope and content, visual ideation, hierarchy and readability, consistency and implementation boundaries. Each round names one main problem, the character to keep and the variable to change; texture, grain and glow are used only when the style clearly needs them, never as a generic patch for design sense.

When turning a generated design draft into HTML/CSS or wiring it into an existing frontend project, **the draft is a "style, palette and layout-skeleton reference", not a rigid drawing to trace pixel for pixel**. Never use the whole bitmap as the page background, and never lock pixels with lots of arbitrary positioning (`position: absolute`) to copy the compressed vertical spacing or malformed small text of the generated image:

1. **Clean art plate redraw and proportion locks (never redraw from text alone and drift, never crop blurry backgrounds)**:
   - **Do not crop blurry parts out of a draft full of text/UI as backgrounds, and do not redraw the background from a text prompt alone** (a text-only redraw very easily shrinks the subject, drifts light and color temperature, and looks nothing like the draft). The right way is to pass the accepted single-screen draft to the image tool as `--ref`, with the instruction **"strictly keep the reference's subject shape, scale, camera position, light and color science; remove all text, top bars, buttons, miniature consoles and charts completely, and fill in a clean background naturally in place"**, producing a high-resolution text-free clean art plate whose composition is 100% faithful to the draft; all text, buttons, forms, charts and miniature consoles are implemented in code as real interactive HTML/CSS/SVG.
   - **Lock 5 hard proportions so proportion distortion does not eat the design**:
     - **Vertical image/text share**: if the draft's upper art area takes `50–56%` of the first screen (e.g. `H2` image above, text below), the real page at `1440×900` must keep a similar height (`450–504px`), never squashed into a `320px` strip; align the horizon height percentage with the draft.
     - **Subject scale and edge bleed**: if the draft's subject (plant, sculpture, hardware, building) takes `50–60%` of the first-screen height and bleeds cleanly off the bottom or right edge, the code container must keep the same large scale and bleed to the edge, never shrinking into a small sticker in the middle surrounded by emptiness.
     - **Plate and container share a ratio**: prepare clean plates in the ratio of the card's real container (e.g. portrait card `3:4`, wide card `4:3` or `16:10`), so `object-fit: cover` does not crop away the subject's key outline.
     - **Do not muddy bright skies with dark gradients**: for light/clear-sky first screens, keep the top bar readable with high-contrast dark ink text or high-quality pill buttons first; do not drag a heavy dark gray/dark blue gradient across the top that darkens and muddies the picture.
     - **Keep foreground/background occlusion (three layers of spatial depth)**: whenever the draft has foreground grass, petals, mist, rock edges or objects over the UI window/large type, never paste the UI flat over the background image; generate a **true transparent-background foreground occlusion layer** from the draft (transparent at the top, solid foreground with a natural irregular outline only at the bottom/edges), and stack it in the page as "background plate `z-index: 0` → real UI layer `z-index: 2` → transparent foreground layer `z-index: 3; pointer-events: none`" with multi-speed parallax scrolling, so the UI truly "grows into" the picture.
   - Use `measure_reference.py` to sample the primary and secondary palette (`--color`) and horizontal column ratios; `--extract` is only for standalone object media with enough pixels that are completely clean and text-free (optionally with `--white-to-alpha` or `--key-color`); never copy the compressed vertical module spacing of a single vertical sketch:
   ```bash
   python3 <skill>/scripts/measure_reference.py <design.png> \
     --color bg=20,20,100,40 --box main=40,120,960,640 --css-width 1440
   ```
2. **Stretch vertical padding and contrast guardrails to real desktop UI scale on purpose**:
   - **Full landing pages / long brand pages**: give the first screen a comfortable desktop viewport scale (e.g. `min-height: clamp(640px, 82vh, 880px)`); every later module must enlarge its vertical padding on purpose (`padding-block: clamp(88px, 9vw, 136px)`), keep `40px–64px` between module headings and content, and let the whole page unfold naturally to a real web height of `3200px–4800px` at a `1440px` viewport, removing the cramped feel of generated modules sitting too close.
   - **Text-over-image guardrail**: when light text or micro-components sit over a photo/art plate, use a restrained subtle bottom/top scrim to keep small body text contrast at WCAG AA (`>= 4.5:1`); a modern gallery footer keeps borderless whitespace, no harsh full-width hard dividers forced in; status dots follow the page's main accent, never a default unrelated green dot.
   - **Back offices and product workspaces**: remove the generated outer window frame and canvas margin so the interface fills the viewport naturally; keep `20px–28px` between the main canvas and cards, `22px–28px` card padding, and `44px–56px` row height for tables and lists at real clickable scale.
   - **Existing projects**: implement within the existing routes, component tree, style system and design tokens by default; when existing components can express it, adjust only layout and design tokens; never rebuild the whole component library because the reference looks complex.
3. **Rewrite copy, clear pseudo-text and fake brands**:
   Small text in generated images often has garbled pseudo-characters with merged strokes, wrong glyphs or stiff phrases, and now and then real third-party brand names slip in. When implementing code, **keep only the original's type-size hierarchy contrast and paragraph rhythm; freely adjust, polish and complete the actual copy**: replace all garbled pseudo-text, messy symbols and real third-party logos/brand names with natural, fluent product copy and fictional partner names.
4. **Re-verify the real screen and "draft vs reproduction" side by side**:
   Check the actual rendering at desktop and narrow viewports with `shoot.mjs` per [Tools](tools.md) and operate the main flows; **when there is a generated reference draft, also produce a side-by-side image with `shoot.mjs --stitch draft.png --label Draft --stitch reproduced-first-screen.png --label Reproduction` and look at it yourself**, checking especially whether subject scale, vertical image/text share, edge bleed, picture brightness and color temperature and miniature UI proportions are faithful to the draft; when the subject shrank or the sky got muddy, fix it before delivery.
