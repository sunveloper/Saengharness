# Design direction

Read this file only when the main entry, the current task or a domain path explicitly asks for it. When the direction is set, handle only the affected parts; when a domain provides a substitute artifact, follow the substitute path and do not re-establish prerequisites from this file.

## Contents

- [Identify the category, break down the benchmark](#identify-the-category-break-down-the-benchmark) (product references and interaction references kept separate)
- [Subtract first, lock the hero and the main action](#subtract-first-lock-the-hero-and-the-main-action)
- [Set the tone first, then seek difference](#set-the-tone-first-then-seek-difference) (includes [translating vague words](#vague-words-must-be-translated))
- [Start a direction with a generation engine](#start-a-direction-with-a-generation-engine) (includes [independent concept generation and gatekeeping](#independent-concept-generation-and-gatekeeping))
- [Set the color](#set-the-color)
- [Set the first screen skeleton](#set-the-first-screen-and-workspace-skeleton) ([persuasion page skeletons](direction-persuasion.md))
- [Direction card](#direction-card)
- [Difference check](#difference-check)
- [North star and echoes](#north-star-and-echoes)
- [The memorable moment](#the-memorable-moment)
- [How a reference becomes a design decision](#how-a-reference-becomes-a-design-decision)
- [Samples, choice, and taste](#samples-choice-and-taste)

The goal of a direction is "what the best team in this category would do, made into this product's own look"; merely "different from the model's default" is not enough. A premium feel comes from a complete language and its details, not from an uncommon theme.

Every theme, material, scene, typeface and color in a direction is derived each time from the current product's content, audience and context of use. When the direction you thought of collides with a common "trendy style", you must be able to state a reason that comes from this product; otherwise pick again.

## Identify the category, break down the benchmark

First write down this product's facts: users, brand, task, real content and objects, usage context, devices, existing media, technical conditions and delivery limits. For devices, state the main viewport and the supported range; when the user did not specify, choose one main viewport by the main usage scenario. Mark whatever is missing as unknown; never fill in your own facts with a reference product's content. Then identify the category and see how top products build the structure and finish users already expect; the later tone and concept may depart only above this floor, and must state the product reason.

Choose and record product references and interaction references separately. They can come from the same company or from different products, but the two kinds of evidence must not merge into one "clean, easy to use" impression. Do it in four steps:

1. **Name the category and the product references.** Write down the category, then choose the two or three with the most distinctive style, not necessarily the most famous. Product references answer what is on the first screen, how content is organized and how the visual identity holds.
2. **Get real screens and break down the product references.** Use the host's browser or search to get real screens of the first screen and key content, save them in the task directory, and break them down against the images, never from memory. When a page will not open or returns 404, try another address once; if it still fails, switch to another company; real screens from two companies are enough. Break them into 6–10 visible elements, each written as "what it looks like, why it is done this way": content hierarchy, first-screen skeleton, typefaces, colors, icons and media, copy tone, and the usage context they serve. Only "clean, whitespace, one accent color" means the breakdown is not done; switch companies and redo it. When screens truly cannot be obtained, write "not seen, from memory" in the direction card's "Product references and trade-offs" and mark the typeface, color and main visual fields as to be verified.
3. **Break down the interaction reference separately.** Pick one company whose core action is mature, get real screens or a recording from entry to result, and write "trigger → object change → feedback → next state", plus the key states the task involves; record control shape and feel only for how they serve this path. Never infer an interaction that does not appear in the product reference from its visual style. When real evidence cannot be obtained, mark it in "Interaction references and trade-offs" and mark the core interaction as to be verified.
4. **Decide separately what to keep and what to replace.** Check item by item against this product's audience, content, task and usage context: keep what holds for the same reason, replace what does not. Product-side trade-offs go into "Product references and trade-offs", operation and state trade-offs into "Interaction references and trade-offs"; neither replaces the other.

When breaking down, tell apart three things:

- **Baseline**: the structure users already expect, e.g. in a gallery the works come first and filters are at the top, in a store the cart is at the top right. Keep it, and users need not relearn.
- **Pattern**: the default layout everyone in this category uses. At least one direction in a round must break it; see "Difference check".
- **Lookalike**: typeface, color, main visual and icons are all the same as some benchmark, with only the name changed. Not allowed in any direction.

## Subtract first, lock the hero and the main action

After breaking down the references, first write two sentences for the first screen and each key state: **what the single hero is; what the single main action is.** Delete or demote repeated explanations, secondary actions of equal weight and decoration that contributes nothing to the task; object names, decision grounds, current state and the main action must not be deleted as surplus. When other actions stay, state how they are demoted, then write one `main action → hero or object change → state feedback` to confirm the action has a visible result.

## Set the tone first, then seek difference

Derive the tone from the product's theme, audience, brand voice and context of use. Describe it with five scales, and write the basis for each:

| Scale | Two ends | What to look at in the picture |
| --- | --- | --- |
| Energy | Quiet ↔ Loud | Saturation, contrast, whether elements collide |
| Finish | Rough ↔ Refined | Edge treatment, grain and noise, whether alignment is strict |
| Density | Sparse ↔ Dense | Whitespace scale, layering, grid discipline |
| Weight | Light ↔ Heavy | Font weight, area of color blocks, shadow hardness |
| Seriousness | Playful ↔ Solemn | Corner radius, illustration language, motion amplitude |

Write the values as "what this product is → which end of each of the five scales", with the basis coming from its audience, content and context of use. Any combination of scale ends can fully hold; what fails is a default without basis:

- The evidence points to loud and rough, but what ships is beige cards, soft shadows and big whitespace. This is the most common failure: the design got ground back to the model's default "quiet premium".
- Conversely, to look fun, forcibly adding grain, torn-paper edges and thick borders to a product that should be quiet.

When the evidence has already locked the tone, all candidates stay within that tone and differ in composition, color identity and main visual. Do not add a quiet minimal fallback option for the sake of "balance". Only when the evidence is genuinely ambiguous should candidates be spread across different tones.

### Vague words must be translated

"Premium, refined, restrained, epic, literary, clean" cannot serve as design reasons. When the user or you say such a word, first translate it into observable decisions:

| Vague word | Translate into |
| --- | --- |
| Premium | First say which kind of premium, then decide the typeface contrast, the way of separating, the spacing scale and the number of hues. Saying only premium decides nothing |
| Refined | Tolerance: how letter-spacing is tuned, to what pixel grid alignment is held, how many shadow levels at most, how many hues at most |
| Restrained | A saturation budget, e.g. accent color no more than 10% of the picture; a cap on motion amplitude; a cap on the number of hues |
| Epic | Scale: how large the display type is, how much area the main image takes, how strong the light-dark contrast is |
| Literary | The character of the type family, line length, line height and colors, with the value of each |
| Rough | Which means are used and to what degree each, e.g. how many pixels of misalignment, how many degrees of rotation |
| Clean | The density level, and what is removed and why. Clean is a result, not an instruction |

A word that can't be translated into observable decisions is deleted from the reasons.

Vague words about motion and interaction must likewise be translated into concrete patterns:

| Vague motion word | Translate into |
| --- | --- |
| Make it move when scrolling | First tell apart scroll-triggered from scroll-driven, see "Two modes of scroll interaction" in [scroll narrative](scroll-narrative.md); when unspecified, treat as one-way and one-time |
| Make page transitions smoother | Choose the transition pattern: mask, overlap or shared element; for trade-offs and durations see "Trade-offs in full-page transition stability" in [motion](motion.md) |
| Background should feel dimensional | **Layered parallax**: the speed difference between foreground and background and which layers get no parallax, per "Parallax and one-take" in [scroll narrative](scroll-narrative.md) |
| First screen needs impact | Specify a single protagonist for the first screen (large type, one physical object, core 3D or video) without piling on secondary decoration; for entrance duration see "Duration and amplitude" in [motion](motion.md) |

## Start a direction with a generation engine

When the main agent needs to start a new concept, follow the independent concept flow below. When the user already gave a complete concept, do not restart; when the entry already named a concept specialty, adopt the specialty's output and do not dispatch a generic concept sub-agent again, but the main agent still chooses and runs independent gatekeeping.

### Independent concept generation and gatekeeping

1. **The main agent prepares only a fact pack.** Write product facts, user and brand constraints, the hero and main action, the interaction baseline that must stay, and media, technical and device limits. Do not include directions the main agent already thought of or preferred styles.
2. **Fresh sub-agents produce concepts.** Dispatch at least one new sub-agent with no history of this task; when parallel work is possible, dispatch several from different fact angles. Give only the fact pack, not benchmark screenshots, the main agent's ideas or other sub-agents' results. Collect at least three candidates, each returning: a one-sentence concept, how the core action is completed, the main visual and key media, one memorable point, asset and technical dependencies. At least one candidate grows directly from this product's own objects or actions, not derived from a benchmark.
3. **The main agent chooses.** Choose as many outward directions as the task routing set: one by default, several only when exploring several explicitly; the requirement of at least three internal candidates does not shrink because of this. Do not settle the answer first and then have sub-agents back it up, and do not accept a repeated concept reworded. For each chosen concept pick a generation engine, write a direction card, then pass the fit and feasibility gate under "Difference check" first.
4. **Another fresh reviewer vetoes or passes.** The reviewer must not be a concept sub-agent; it gets only the fact pack, user constraints and the chosen direction cards, not the main agent's recommendation. For each card it writes "pass / return + reason": check audience, brand and task fit, core interaction, asset and technical cost, device constraints, and the six differences; when several directions only reskin the same benchmark, or a direction is only a filler, return the whole set. After the main agent fixes them, the same reviewer re-checks; only when all pass are they sent to the user or built into first screens; never ignore a return on your own. This step reviews only concepts, direction cards and grayscale, gives no visual score and does not replace a real-screen review.

When the host cannot dispatch sub-agents, the main agent completes it itself with the same inputs and deliverables and marks "concept generation and gatekeeping not independent" in the design note; the fit and feasibility gate still applies; never claim independent review.

### Translate the concept into a generation engine

Every direction starts from a concrete engine, not from adjectives, and different directions should preferably use different engines. The engine's content comes from this product's evidence: audience, content, context of use and the brand's existing assets.

- **Material × environment**: one material placed in a specific environment. From it derive lighting, depth, edge treatment and the damping of motion.
- **A concrete scene**: a scene with a time, a place and light. From the scene's light, sound, materials and rhythm derive texture and motion speed. Suits mood-driven tools.
- **Character archetype**: give the product a concrete personality, and let the personality decide typeface and movement.
- **A design movement or cultural grammar**: choose a design movement or visual tradition that has a real link to the product's theme, audience or region, and borrow its grammar rather than pasting its patterns.
- **A whole expressive form from another field**: borrow the way another field's medium or artifact expresses itself. Borrow only its one or two most recognizable techniques, and the page itself stays its original genre; do not move that medium's parts over one by one, which becomes a pile of props.
- **Break one concrete convention**: change proportion, reading order or how operations are organized, while staying readable, learnable, fully functional and executable on the target device; never treat glaring colors or uncontrolled composition as an engine.

The engine decides structure, feel, texture and motion; color is set separately in the next section.

## Set the color

The product's own brand assets, physical objects and content imagery are the first source of color; when the main visual is the product's physical object, the main color can be taken straight from it. When there is no ready main color, don't directly take the inherent color of the material or scene in the generation engine as the main color: once a metaphor lands on brass, wood grain or darkroom, different products end up colliding in the same set of colors. Set it in three steps:

1. First write two lines, shared by the several directions: what the most natural default palette of this category is, with base and accent colors; which hue and lightness each broken-down benchmark occupies.
2. Each direction sets a different hue and lightness, or explicit black and white, with one sentence saying what in this product it comes from: content, audience or brand assets. Avoid the palettes of the benchmarks just broken down; at least one direction steps out of the category's default palette.
3. Write at least three layers: base color, main accent color, and the selected background, stroke and disabled state derived from them.

Black, white and gray plus one accent color, or even no color at all, is also a complete color identity, and then color is left to the content: product screenshots, the user's photos, a painting. Don't separate directions by light and dark: the number-one failure is "one light, one dark, one warm"; each direction should have its own hue family or material feel, with light/dark only a result.

## Set the first screen and workspace skeleton

Once the single hero and main action, the concept and the key media source are set, first draw the grayscale structure, then implement it as a first screen with visual detail. Draw only the main-viewport first screen per direction: only gray blocks, necessary text and action markers, stating content hierarchy, object positions, state feedback and the reading start; the single hero carries the highest visual weight, the single main action sits next to it or right after it, other actions are demoted. When the core action changes state, add one before and one after. Add grayscale for the other end only when it changes layout or input; otherwise leave it for a check after implementation; never write two plans at the concept stage.

When the grayscale cannot tell the hero, the main action or the state change apart, redo the priorities; when structures are the same, rewrite the structure first, never wait for typefaces, color and the main visual to rescue it. Except for a headline the concept already fixed, write the rest of the copy after the skeleton and fit it to the skeleton. Choose the structure by page type:

- **Pages where users come to hear a line, see a picture, be persuaded** (landing pages, brand pages, product launch pages, exhibition pages):
  Choose from the 8 first-screen skeletons, stepping out of the default left-right split template. See [persuasion page first-screen skeletons](direction-persuasion.md).
- **Pages where users come to view content, pick things or handle objects** (galleries, stores, feeds, docs, portfolios, tools and admin):
  The first screen is the first row of content itself or the workspace. Title, current scope, state and global filters merge into one compact top bar; the first row of content must appear whole on the first screen; no first-screen slogan and no paragraph explaining what the page is for. A multi-module workbench shows the main data, decision grounds and next action at the same time within the desktop main viewport; core modules and the first rows of the main table are not pushed off the first screen; the same number appears only once. Summary numbers match the details; full details and logs slide out or expand after an object is selected; never stuff the desktop with layers of small cards and screen-filling colored tags.
- **When both apply** (e.g. a store home page with a campaign banner on top): go by what users most often come to do; the banner may stay, but it must not push the first row of content off the first screen.

## Direction card

Write one direction card per direction, filling every field with a concrete choice, not adjectives. When explicitly exploring and building several first screens, the tone, product references and trade-offs, and interaction references and trade-offs are shared by all directions (when candidates spread across different tones, each fills its own tone); each direction first fills north star, hero and main action, generation engine, first-screen skeleton, typefaces, color, main visual, icons, control grammar, core interaction, memorable point, assets and technology; the remaining fields are completed after the direction is chosen and before building the full page. When deriving layouts, each layout variant rewrites only the first-screen skeleton, page structure and main visual fields:

| Field | How far to write it |
| --- | --- |
| North star | One sentence of intent that can guide trade-offs: what first impression it gives, and what the whole page unfolds around |
| Hero and main action | The first screen's single hero, single main action, the visible result after the action; how other actions are demoted |
| Tone | The values of the five scales with their basis |
| Product references and trade-offs | Category, reference sources and real-screen paths ("not seen, from memory" when no image was seen); what content, skeleton and visual identity each keep or replace, and why |
| Interaction references and trade-offs | Core interaction reference and real-screen or recording paths; what is borrowed, written as "trigger → object change → feedback → next state", how key states are adjusted; mark it when there is no real evidence |
| Generation engine | Which one was used, what exactly it is, and what evidence from this product it comes from |
| First-screen skeleton | First write what users come to the first screen to see. A content page states how many objects the first screen shows and how many lines the header takes; a persuasion page states which one it picked from the skeleton table. Attach a main-viewport grayscale wireframe: what each block is, how much area it takes, where reading starts, where the main action and state feedback are |
| Page structure | How the part below the first screen is organized, e.g. single-column immersive scroll, or three columns of navigation, content and detail |
| Form of each section | What each major section below the first screen (product sample, features, pricing, privacy, closing, etc.) grows into in this direction. The form is derived from the generation engine, not the same module with a color swap |
| Typeface | Specific type family, weight and scale relationships: what is used for display, body and numbers, and how big the differences are |
| Color | Written per "Set the color": hex values and their uses, at least three layers, plus one sentence on what in this product it comes from |
| Main visual | Which image or graphic carries the mood and identity, and whether it comes from reuse, generation or the typography itself |
| Icons | Which set, what stroke weight and caps, or no icons, using characters and numbering instead |
| Control grammar | One shared shape and feel for buttons, inputs, selection, tags, states and motion, stated in one sentence, e.g. how large the corner radius, how thick the stroke, how it changes when pressed |
| Core interaction | From which entry the user performs one main action, how the object changes, what feedback is seen, which state it enters; which key states are involved |
| Memorable point | One or two places of concentrated effort: at which moment or position, with what material, action or drawing method; see "The memorable moment" |
| Assets and technology | Source, count and production cost of key media; the technology and existing dependencies the interaction or rendering needs; when any item exceeds current conditions, change the plan rather than writing it as to be solved later |
| Motion | Write the feel as "an onomatopoeia + an action of a physical object", with the object found in this product's domain; how each of the three basic motions moves and how they echo each other; for landing-page-type pages also write the scroll storyboard (section entrances, which scroll-driven narrative was chosen), see [scroll narrative](scroll-narrative.md). See [motion](motion.md) |
| Structural breakthrough | The one deviation from convention that changes the first screen's structure, and how it amplifies the north star. Local details such as handwritten notes, textured buttons and strikethroughs don't count |
| What is given up | Common practices this direction deliberately does not want |

The north star, typeface, palette and traits are written straight into the comparison page manifest and shown together with the picture.

## Difference check

After writing direction cards and before building first screens, first pass the fit and feasibility gate, then compare differences. A single direction passes the same gate; with several outward directions each must pass; if any item fails, rewrite that direction, never demote it to a filler:

- **Audience, brand and task fit**: each item points to product facts and user constraints; return it when the fit basis cannot be stated; never make one worse on purpose to flatter the recommended one.
- **Core interaction can be walked**: there is a path from the single main action to the object change and result, and key states have somewhere to go; return it when only the style can be described and no operation result can be stated.
- **Asset and technical cost is feasible**: key media have a source; production volume and technology are within the task authorization, project dependencies and budget; return it when it only holds with media, capabilities or dependencies not yet obtained.
- **Device and input are executable**: the main viewport's grayscale, input and feedback are written out; when the other end changes structure or input, a plan was added. Never leave known device problems to "later adaptation"; with no device differences, write no separate responsive note.

With several outward directions, also compare six items side by side: first-screen skeleton, typefaces, color, main visual, core interaction, memorable point. When deriving layouts from the chosen direction, compare layout only and do not force a rewrite of the core interaction; when the user gave brand guidelines, typefaces and colors may be shared; the other rules still apply:

- **Compare grayscale wireframes, not descriptions**: put each direction's main-viewport first-screen wireframes side by side. When descriptions differ but the wireframes are the same structure, rechoose the skeleton; for candidates that filled in "page structure", page organization must not be identical with only colors and textures swapped either.
- **At most one of the four visual items the same**: among first-screen skeleton, typefaces, color and main visual, any two directions share at most one; otherwise rewrite with a different generation engine. Each direction has its own hue family or black and white, not distinguished only by light and dark; see "Set the color".
- **Compare core interaction and memorable point too**: write how the operation path, object change, feedback and key states differ, and which action or moment users will remember in the end. When the core interaction must be the same because of the task, state the reason; never pass off moving a button as an interaction difference; when skeleton and core interaction are the same and the memorable point is only a decoration swap, judge it an isomorphic reskin and return it directly, never into the comparison page or a recommendation.
- **At least one clearly different, but all fit and feasible**: at least one direction differs clearly from the others in skeleton or core interaction, and all outward directions pass the gate above. The difference comes from how the task is solved, not from winning with extreme colors or composition.
- **At least one breaks the category pattern**: within the same tone, at least one direction does not use this category's default layout. Breaking the pattern is not abandoning the baseline. Common patterns are as follows:
  - E-commerce: big banner, product grid plus footer.
  - Social: bottom tab bar, feed plus floating button.
  - Landing page: main visual, features, testimonials, and a final call-to-action button.
  - Chat: contacts on the left, messages on the right.
  - AI and developer tools: black background, purple-blue glowing diffuse halos, floating particles and cookie-cutter pill buttons.
- **No lookalikes**: look at each direction side by side with the benchmark it broke down, and redo it if it looks alike; for the definition see "Identify the category, break down the benchmark". Keeping the baseline is not a lookalike.
- **Blind look**: cover the names and descriptions and look only at the pictures; you should still be able to say the different feeling each direction gives.

With several first screens, compare the real screens once more after building: view the first screens side by side in the comparison page, squint and look only at light and dark blocks. If the block distributions are similar, for example a big block on the left and a small one on the right in all of them, go back to the skeleton table and redo it even when typefaces and colors differ; never patch it with different decoration.

## North star and echoes

After the north star is chosen, turn it into relationships consistent across the whole page: who is the protagonist of each screen, how secondary information steps back, which typography or graphic recurs across the page to form rhythm, and where contrast makes the main action stand out.

A structural breakthrough must change structure, e.g. the first screen's skeleton, proportions or reading order, not add one more decoration; it either makes the theme stronger or leads people to the key action. During polish, don't grind down distinctive choices. If a newly added element cannot strengthen the same intent, don't add it.

## The memorable moment

For each direction pick one or two places for concentrated effort and keep the rest quiet. The memorable point is usually one action of one component: result, material, light and shadow, feel and rhythm all done right.

Where to look:

- **Actions the user takes.** Tap, drag, toggle, submit are more likely to become the memorable point than scrolling.
- **Key moments.** Payment success, first task completed, upgrade, delete, upload, waiting for a result. Emotion is strongest at these moments, and a small animation pays back the most.
- **Corner pages.** 404, empty state, loading, footer. Nobody expects them and the risk is low, so they shine most easily.
- **When AI is working.** Make the process visible, and let the difference between in progress and done land directly in the picture and content changes, not just a spinner.

How to think:

- **Let the result happen on the spot.** A state change doesn't just swap an icon, but makes the affected thing change on the spot. The user sees the result, not a control putting on a show.
- **Draw numbers as visible quantities.** Percentages, durations, balances: first ask whether they can be drawn as area, length or count. The number is only a label; the quantity is the picture.
- **Deliver the result by borrowing real things from this domain.** First look at what the user holds in hand and sees when doing this task, e.g. audio tracks, canvas layers, parcels, bills, and borrow their look and action to hand over the state. Retro props such as receipts, printers, cassettes and old game consoles are already overused; don't apply them if unrelated to the product.
- **Give controls physics and personality.** Dragging has elasticity and weight, pressing has a light-and-shadow change, and pulling too far snaps back reluctantly.
- **A drawing method must have a statable source.** Dot matrix, ASCII art, pixels, particles, photoreal materials: choose such a method only if you can say it comes from what the product does. If you can't state the source, don't choose it; once chosen, use it from the main visual through loading, icons and empty states.

## How a reference becomes a design decision

First say what the reference is for: borrow its visual relationships, treat it as a quality floor, or reproduce it exactly. Look at the image before describing how it looks. When borrowing, take the relationships, e.g. "the title is heaviest, the image carries the mood, supporting information is pressed very light", then reorganize with the current content; don't copy the reference's business modules, logos and copy. A borrowed metaphor must land as concrete interface decisions, not become a simulated shell that gets in the way of operation.

What the reference lacks is also a decision. If the reference's first screen has no title area or explanatory paragraph, don't add them for it; decoration the reference doesn't use shouldn't be added back either.

## Samples, choice, and taste

Directions build only the first screen; never start with several complete products; by default build one direction and confirm once, see [Light path](light-path.md); when explicitly comparing, follow [Explicit exploration](task-explore.md).

For the first screen, pick the page that exposes the direction's strengths and weaknesses: a product with a complex form can't be done as the cover only.

A page introducing a product must let the user see what the product actually delivers: a generated report, an exported contract, a piece of processed real data, not just a text promise of "what it can do". This sample is often more persuasive than a feature list, and most easily becomes the protagonist of some section below the first screen.

Recommendation reasons come from comparing task fit, distinctiveness, content capacity, readability and implementation cost. When asking the user to add taste, ask what feeling they want, what they don't want and why, and what must stay. When the user only says "a bit more premium" while settling the direction, follow up with the translation table above, or show two small samples to compare.

Write the chosen direction and taste into the design notes as the baseline for later judgments. When a reviewer proposes a new style, first judge whether it solves the original goal; re-explore only when the current direction truly doesn't fit or the user changes the goal.
