# Media

Where images come from, what job they do, and how they join the page. For the characters, props, collectibles, and atlases that game, collection, and nurture products need, see "Media sets".

## Contents

- [Decide what the image does first](#decide-what-the-image-does-first)
- [Reuse, generate, or hand it to code](#reuse-generate-or-hand-it-to-code)
- [Make the image carry meaning](#make-the-image-carry-meaning)
- [Write the prompt](#write-the-prompt)
- [Place it in the page, then judge](#place-it-in-the-page-then-judge)
- [Make the image and page one piece](#make-the-image-and-page-one-piece)
- [Let one painting be the stage](#let-one-painting-be-the-stage)
- [Unify heterogeneous media in monochrome](#unify-heterogeneous-media-in-monochrome)
- [Deriving a main visual for abstract technology](#deriving-a-main-visual-for-abstract-technology)
- [Media sets: characters, props, and atlases](#media-sets-characters-props-and-atlases)
- [Real textures and science and engineering media](#real-textures-and-science-and-engineering-media)
- [Real-time 3D](#real-time-3d)
- [Optional path: generated video](#optional-path-generated-video)
- [Files and notes](#files-and-notes)

## Decide what the image does first

Media is where design starts, not decoration filled in after the layout is done. Ask first: if only one image, one headline, and one action were kept, which image deserves this spot? Then decide whether more modules are needed.

- **Tell where the gap comes from.** Is it a problem of information and composition, or is an image that expresses the product and brand really missing? Never cover hierarchy problems with more images, light effects and animation, and never substitute generic gradients and geometric shapes for a necessary image just because code is easy to write. When the concept or container structure does not hold, veto the current plan and change the direction and skeleton first; do not keep generating images to rescue it.
- **Give every image a one-sentence job.** Does it show an object, explain a relationship, or build brand and mood; what should people understand at a glance? If you can't answer, don't look for or generate an image yet. Don't repeat in text what the image already makes clear.
- **Back offices and tools need the same judgment.** Object thumbnails help recognition, content covers support browsing, maps or spatial diagrams help location, and diagrams explain relationships; they can be the most valuable part of the interface. When a pure-data task truly doesn't benefit, keep a clear data presentation and don't force in atmosphere images.
- **The image follows the north star; the page then answers the image.** Subject, viewpoint, scale, light, color, material, and negative space are set by the design north star; the page's type, background, edge treatment, and motion build a response from this image, and one controlled contrast can also make the main action stand out. Images in the same group share subject scale, viewpoint, light, and edge quality; that is not the same as putting one filter over all of them.
- **The image is structure, not an illustration in a box.** Let it cross layout divisions, fill the first screen, or overlap text; for how, see "Make the image and page one piece".
- **Look at one round in the real page first, then extend to other areas.** While media is not in place, an aesthetic review of the placeholder version is not a final pass.

## Reuse, generate, or hand it to code

- **Reuse what fits.** Actually look at the image before citing its features; when good media already exists, design around it, and don't regenerate just to prove a tool was used.
- **Prepare real bitmaps for natural subjects first.** When plants, food, people, spaces and natural materials carry the main visual, make custom bitmaps first by default, or reuse media you have actually looked at that fits the direction. Simple vectors are only for icons, data and graphics with controllable structure; a main visual that needs a natural look must not be faked with thin line icons.
- **Make it if there is none.** When no suitable existing media exists, proactively produce the key media; don't skip this step because you're writing frontend code. For generated media, use the host's native image generation when it has one and the task allows it; when the host cannot generate images, give one friendly hint only in directions that need images, and continue the task as usual. Never connect a paid image service on your own. Follow the input and editing rules of the tool you use. Beyond the main product itself, you can also build the product's regional setting, raw-material texture and process details into the same set of visuals, so the page has full context instead of just a few isolated studio shots on white. When you need real materials, designed objects, historical photography, engineering survey drawings, old maps, scientific engravings or real aerospace footage, use `curate-media.mjs` to search Poly Haven, Wikimedia Commons, major museums' open collections (including Japan's national museums and National Diet Library), LOC, Wellcome and NASA into the local `assets/`. Items whose license doesn't allow putting them in the page are still useful: download them into a directory that is not shipped and use them as reference images for generation, taking their subject, era, composition and material cues, without letting the result copy the original. Commands for fetching by id, direct texture links, contact sheets and video posters are in [Tools](tools.md#search-and-download-real-media); downloads generate `SOURCES.md` automatically; keep each item's license and attribution from it.
- **For physical objects that must deform live with interaction, combine multi-layer vector or real-time rendering with static images.** For areas like configurators, spec switching, and cutaway breakdowns, where proportions, parts, or color must change the moment the user clicks, a single unchanging static photo disconnects the interaction from the picture. Leave static images for atmosphere, region, and material close-ups; draw the subject that needs live linkage with inline SVG (with three full layers of detail: outer contour with lit volume, structural connectors, and surface texture; don't draw a thin flat-color icon) or Canvas/3D, so every switch is delivered on screen immediately.
- **Bitmaps and code split the work.** Bitmaps handle natural form, material and light; code handles interaction and accessible interface. Text, buttons, forms, data labels and regular layout are always set in real HTML/CSS, never drawn by the image model, and a full screenshot is never the interactive deliverable: generated text is error-prone, cannot be edited, and cannot be selected or read by screen readers.
- **Offline limits only runtime.** The page must not request external media at runtime; during production you may still generate with image-gen as authorized, then package the results into the local `assets/`. Offline delivery is no reason to skip custom media.
- **Substitute only without generation ability.** Only when no existing media fits the direction and you confirmed this task has no usable generation ability, pick temporary substitute media or multi-layer vectors whose license and actual display quality are acceptable, and attach a media brief stating the subject, angle, material, light direction, whitespace and size still to be made. Never install tools automatically, switch to paid services, or ask the user to paste keys into the conversation.
- For objects that rotate, have physics, or change with viewpoint, see "Real-time 3D"; for predetermined continuous change, see "Optional path: generated video".

## Make the image carry meaning

The most common failure of generated images is not poor drawing but drawing too full: the richer the detail, the more it looks like a stock photo, and once in the layout it has no focus and no relationship to the page.

A "nice scene" unrelated to the product only steals the show in the layout; detail everywhere means no focus. When drawing a real object or real scene, give the subject's texture and light full treatment, and keep the background and the area where text goes clean; when drawing an abstract function or before/after change, you can flatten large areas to a single color, a white model, or defocus, and let only the few key spots show color, light, or detail.

Choose a subject that can "connect" with the page:

- A single object that can cross the boundary between two color fields.
- A line-like object that can extend out of the frame.
- A space that can be annotated: a model, map, cross-section, or floor plan.

Such a subject can later join with the page's lines, annotations, and blocks into one piece; a self-sufficient landscape photo can't.

## Write the prompt

Write in a fixed order, one or two sentences each:

1. **Subject and form of presentation**: what the thing is, and in what genre it is presented (photo, illustration, model, or diagram); derive the genre from the page's direction.
2. **Composition and negative space**: the subject's position and share in the frame, and which block is left empty for text. Following the chosen first-screen skeleton, state the area the subject occupies and its share, and make the block left for text fully clean. The empty area must have no highlights, reflections, or messy texture, to keep text clear and readable.
3. **Safe distance**: don't let the subject, pedestal, and shadow touch the text edge; leave a gap of about 10%, so text doesn't overlap the object when the screen narrows.
4. **Background**: write the hex color value the page actually uses, or require a fully transparent background. When color values match, the edge blends naturally into the web page and no extra CSS mask is needed to fix it.
5. **Material and light**: key light direction, fill light, texture. Multiple images on the same page use the same light direction. Floor reflection fades naturally toward the negative-space side and doesn't sweep across the text area.
6. **Exclusions**: no text, logos, pseudo-code, interface screenshots, or stray floating objects; for small icons or transparent images note "no ground shadow", and leave the outer shadow to frontend CSS `filter: drop-shadow(...)`.

## Place it in the page, then judge

Look at it in the real page at real size; don't judge it in an image viewer. An image that looks great alone often turns out, in the layout, to have a subject too full, the wrong orientation, or negative space in the wrong place.

If it's wrong, change the prompt and regenerate, stating what to change, e.g. "move the subject right, leave half the space on the left", "remove the floor reflection, make the background the page's color value". Don't rework the layout around an unsuitable image. Each round generate only a few candidates with

**A/B share the media.** Each version uses the same batch of originals and exports of equal quality, changing only the variable under test; never pit custom bitmaps against low-quality substitutes, or a media gap gets misread as a design gap.

## Make the image and page one piece

**Background blending.** Main visuals and large images that should melt into the background get no frame and aren't shut in a rounded card: sample colors from the image's four corners, and use the same value for the page background, or use a CSS mask or exported fade to fade the four edges into the background color. With a solid background, if the base color in the prompt matches the web page, the edges join naturally.

**Transparent images.** First place on the final background and check edges, white fringes, and leftover checkerboard; check the transparency channel by pixels, not by file extension. Don't bake shadows into the image; have the page add shadows according to the actual background, so it stays correct when the background changes.

**Crossing structure.** Place a transparent object on the boundary between two color blocks or two sections, so it belongs to both sides at once.

**Image and code relay.** The generated image handles the material and light that code can't produce, such as metal, glass, models, and light and shadow. Code handles the parts that need to be precise, editable, and continuing, such as lines, paths, and annotations extending out of the image. If the image has a section that should continue into the page, crop it off and continue it in vector. That way it passes accurately through the layout, carries real text, and re-routes at different widths.

**Annotations.** Annotate on an image with thin leader lines plus text, not bubble cards with background fill and shadow. Leader endpoints must hit real positions in the image: use a fixed size and position for the image in the layout, and convert coordinates from image pixels. On narrow screens hide the annotations or turn them into a list under the image; don't let them drift to wrong positions.

**Narrow-screen cropping.** Don't scale a whole large scene down proportionally until it can't be seen. Crop the focal region from the original and save another version for narrow screens, or use object positioning to hit the focus. For both desktop and phone crops, keep the spots that carry information.

**One image, many uses.** The ending or other sections can use a close-up crop of the same image; this is more unified than generating another image whose light and style don't match.

## Let one painting be the stage

Another usage is exactly the opposite: the image doesn't convey information, only mood; the interface stays black-and-white and restrained, and the whole page uses a single brushstroked painting as its only source of color.

- **The painting is the stage; the interface performs on it.** Place a simplified version of the real interface on the painting, with the painting showing around it. When scrolling, the painting stays fixed and only the interface content in front changes, which fits "scroll narrative".
- **Crop boldly.** Keep only one corner or one part of the painting, close to abstract, so it doesn't compete with the interface. The subject needn't literally relate to the product, but the character must match.
- **Loose and tight set each other off.** The looser the painting, the more precise and clean the interface should be; shown together, each looks better.
- **Use it sparingly.** One painting runs through the whole page, or appears in only two or three places, such as the top of a pricing card and the footer; don't give every section one. Paintings on the same page share the medium and brushwork.
- **Demonstrate with a simplified real interface.** Blur secondary content or replace it with skeletons, and make only the part being explained clear; draw numeric comparisons directly with interface elements, such as two progress bars of different lengths, instead of making a separate chart.

## Unify heterogeneous media in monochrome

When introducing historical paintings, statue portraits, or external photography, color bitmaps easily clash with the interface's theme color. Unified monochrome treatment can pull media from different sources into the current direction:

- **Monochrome mapping**: convert the media to high-contrast black and white, then map shadows and highlights to the page's primary color and base color.
- **Halftone dots and dot-matrix dithering**: apply halftone dotting or a faint scanline treatment to realistic images to dissolve the photo's realistic texture, so it can coexist with the typography and grid.

## Deriving a main visual for abstract technology

When there is no product screenshot, don't fall back to a generic colorful glowing orb or big gradient. Find a tangible object in what the product handles: what the data it reads and writes looks like, what tool or process it replaces, what its users have at hand. The form of presentation must meet two conditions: large areas with steady tonal steps that text can sit on, and lines and rulers in the picture that SVG/CSS can continue drawing. When no tangible object can be found, hand the main visual to the typography itself.

## Media sets: characters, props, and atlases

Game, collection, and nurture products need not a single illustration but a whole set of media that will be placed, flipped, and compared repeatedly.

- **Write a style note first.** One sentence each for drawing method, viewpoint, light direction, material, proportion, and palette; prompts for the same batch all follow it.
- **Distinguish a series by silhouette.** Unify proportion and light direction, and distinguish individuals with silhouette features such as ears, props, and accessories, not just a color swap. Scaled to the actual display size, they must still be told apart at a glance.
- **Derive state sequences from the same media.** Growth stages, front and back, before and after opening, and different actions all edit variants with the first image as reference, keeping the same character, never generating each state independently; align each state's landing point to the same baseline.
- **Cut transparent atlases by silhouette.** Leave transparent spacing between cells and crop by actual silhouette, not by an even split of cells; otherwise tree crowns get cut off and fragments of neighboring cells come along. Check alpha pixels, not the preview's background color, then place on the final background and look at the edges.
- **Pasted onto an object, both sides must hold up.** Media that will flip, fall, or turn to the side needs both front and back, with edges closed along the silhouette. Leave lighting to the scene; don't bake in light and shadow opposite to the scene's direction.

## Real textures and science and engineering media

Pick by reading the contact-sheet PNG generated by `--sheet`; `imageUrl` is for downloading; the edge colors, paper base, and clean areas in `look` correspond directly to the background blending, multiply blending, and text-overlay positions below. Poly Haven's `textureMaps.diffuse.url` is the surface color map, and `roughness` and `normal` supply roughness and normals for real-time materials respectively; rendered spheres and model previews are not suitable for tiling.

- Use the Diffuse JPG for CSS `background-repeat: repeat` or an SVG `<pattern>`, and check the seams on all four edges and the repeat frequency at final size. Some media repeats along only one axis; don't judge from the thumbnail alone that it is seamless on both axes.
- In Three.js use sRGB for color maps and linear data for roughness and normals; this tool selects OpenGL normals, so check the direction against the model's UVs and the actual lighting. For tiled materials set RepeatWrapping on both axes; the UV maps in a model's glTF dependency list are for that model and can't be treated as seamless materials.
- For survey results, pick only LOC hh drawing resources, and look at photos, survey notes, and drawings separately. For maps and engravings, the IIIF original size and the download size may differ; judge by the width and height of the downloaded output whether it can support page zoom and annotation.
- NASA video search excludes items whose title or keywords explicitly mark them as animation, simulation, or visualization; still watch the footage to confirm it meets the live-footage requirement. The first-frame poster is a static fallback; check background playback, looping, and cropping in the real page first.
- License follows the media record. Poly Haven outputs CC0 and source attribution, and Wellcome keeps each item's license; LOC does not presume all items are free of copyright restrictions. Met, AIC, Cleveland, and Rijksmuseum take only public-domain or CC0 items; Japan Search takes only CC0, public domain, CC BY, and CC BY-SA; Commons follows each file's own license, and for BY-SA recolored or composited works, share under the same license. The V&A public API can reach high-resolution images, but public access does not equal authorization for homepage, commercial use, or high-resolution publication, so those are marked `reference`. NASA usage terms retain third-party attribution and restrictions. The official terms are kept together with `SOURCES.md`; when attribution must be shown, put it in the footer or the project's media notes.

## Real-time 3D

Use real-time 3D in three cases: objects the user wants to rotate and inspect; physics such as stacking, collision, pushing, and swinging; materials that change with viewpoint, such as glass, metal, and transparent plastic. Don't use it when one generated image can express the thing, or merely to look premium.

- Use a mature engine like three.js, and add a rigid-body library only when physics is needed. Generated images serve as textures, sprites, or ambient-light sources; code handles space, motion, and force.
- Acceptance looks at the picture, not whether a library was used: stills show volume, perspective, contact shadows and material distinction; sequence images show the relation of actions; direct operation shows whether motion is continuous and force carries to the pushed object. Recording conditions per [Tools](tools.md); sequence images do not prove feel at normal speed.
- For a newly built small sample, download the library into the task directory's `vendor/` with its license, and don't reference a CDN; for existing projects, bring it in the way the project already handles dependencies. Pages and textures loaded as modules must be opened through a local server; when double-click opening is required, bundle into one plain script, with textures inlined or in the same directory.
- Cap the device pixel ratio at 2; pause frames when the page is hidden or scrolled out of the viewport; show a static image of the same scene when WebGL is unavailable; under reduced motion, compute results as usual and turn off only camera shake and decorative performance.
- Before screenshots, confirm the canvas actually drew content; see [Tools](tools.md).

## Optional path: generated video

When you want a clip that can loop over the page, check three things first: whether the start and end join, whether the subject's edge is clean, and how the background is handled. Generating on a solid background and then keying is only one method worth trying: transparent and reflective objects may lose edges after keying or carry the background's color, so view them on the final page background.

When chaining several videos into one narrative, use the last frame of the previous clip as the first frame of the next, or plan the keyframes of all clips together in advance. When playback progress is controlled by scroll or gesture, check jumping to any frame, reverse playback, loading speed, and memory use; don't default to decoding the whole video into large individual images.

For objects that need refraction or light transmission, such as glass and crystal, first generate the picture on the final page's background color, so refraction and shadow are baked into the media, then remove the background with a video matting model. Generating directly on a green screen and then keying makes the refraction carry green. Pre-rendered refraction and lighting correspond only to the background at generation time; don't promise real-time physical effects that respond to arbitrary page content.

A video with a transparent background, like an image, can straddle the boundary between two sections; for how, see "Crossing structure" above.

## Files and notes

- Images that are generated, downloaded, or given by the user: before putting them in the page, export at 2x the display size; don't embed the original large image directly. Use JPEG or WebP for opaque images and WebP or PNG for transparent ones; keep each to a few hundred KB. Embedding as a data URL adds roughly another third in size. Compression, scaling, multi-size `srcset`, ratio cropping, and transparent trimming are done in one batch with `node <skill>/scripts/prep-image.mjs`; see `--help` for usage.
- Keep the original and processed versions; for generated images record the prompt, and the model and actual cost (money or credits) only when the tool states them; mark missing items "not provided", never estimate. Record source, use and processing for every piece of media, distinguishing reuse, cropping, generation and post-processing.
- Generated images and substitute media must not pose as real product screenshots, real venues, real people, or product evidence.
