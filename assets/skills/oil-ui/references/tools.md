# Tools

The programs bundled in this directory do not need their source read. In commands, replace `<skill>` with the install directory of this Skill. This page only says when to use each one and the most common commands; for all options, action syntax and output files see each tool's `--help`. When a command is written wrongly, the error message gives a form you can copy.

When you need to generate files, first settle the process-output location and each tool's working directory using [task workspace](workdir.md). With no project convention, use `.oil-ui/<task name>`; an explicit output path always wins, and the screenshot tool and final image processing each have their own cwd requirements.

When the task already named a screenshot tool, use it; when the host provides the dedicated tools listed in the next section, use the host's. Otherwise capture evidence with `shoot.mjs`: it starts a separate temporary browser, never touches the user's browser data, and runs readability checks; a generic browser tool in the environment cannot replace this step. Clicks, fills, submits and refresh read-backs already walked by `--steps` are not re-run in a second browser; add a generic browser only for continuous interactions `--steps` cannot express. Fall back to generic browser screenshots only when Node 22 or a usable Chrome, Chromium or Edge is missing.

## Host tools

When the host ships its own screenshot, media, image-generation or comparison-page tools, use the host's directly and do not run the matching script in this directory, e.g. a harness's `oil_ui_shoot`, `oil_ui_media`, `oil_ui_image`, `oil_ui_explorer`. Command-line flags in this skill map to same-named fields in the tool, hyphens turned into camelCase: `--stitch` maps to `stitch`, `--match-width` to `matchWidth`; `--full` maps to `fullPage`; several `--steps` map to the string array `steps`.

## Screenshots and screen recording

### When to capture, and how much

Screenshots serve two purposes; do not mix them up:

- **A quick look**: after a batch of edits, you want to see the effect. Capture only the current screen, with one command. Collect a batch of changes and capture once after finishing them, not once per edit; if the page has not changed, do not capture again.
- **Evidence**: keep standard-viewport images before review or delivery. Cross-device responsive tasks use `--size desktop,mobile` (1440×900, 390×844); when explicitly phone-only or desktop-only, capture only that end. Add one or two representative interaction states as needed, walking real operations with `--steps`; use `--states` only when the page already reads query parameters; never add a `?state=` route to the page for screenshots. Add `--full` (`fullPage: true`) only for long pages; when a page is unsuitable for a full-page capture the tool says so; follow it and capture the viewport. Add `--sheet` to compare states, `--mask` to mask text; direction previews capture only the first screen each.

For motion, by default generate timed sequence images with `--frames`, or let the reviewer open the page and operate it directly. Use `--record` only when feel at normal speed really must be judged and the reviewer can play video; never record just for delivery. When a full evidence set is really needed use `--evidence --frames <count>`; add `--record` only when the recording conditions above hold.

Each review round re-captures only the evidence this round's changes affect. States and motion not touched reuse the previous round's files; say at handoff which ones are reused; when unsure whether something was affected, e.g. a shared style changed, re-capture that item. When a reviewer only asks for wider coverage without saying which judgment lacks grounds, add no images and no extra round.

### Common commands

Cross-device responsive page:

```text
node <skill>/scripts/shoot.mjs index.html --size desktop,mobile --out shots
```

| What you want | Add |
| --- | --- |
| Standard viewports for the task's devices | Cross-device: `index.html --size desktop,mobile --out shots`; single device: `--size mobile` or `--size desktop` (size omitted defaults to phone; add `--thumb` to see only the whole) |
| Capture several candidates at once and get a side-by-side sheet | Pass the candidate directory (e.g. `explore`) or several HTML files; one browser session captures them all and produces `sheet.png` automatically |
| Look only at a changed local component or region | `--selector ".card"`; it scrolls into view automatically and captures only that element's area |
| The page already switches views with URL parameters | `index.html --param tab --states queue,points --out shots`, e.g. `?tab=points` |
| Capture several named interaction states at once | `--steps "open: click .open" --steps "submit: click .open; fill #name text; click .submit" --out shots`; each group reopens the page, so write the full entry steps in each group |
| Check scroll motion on a long page | `--frames 8 --steps "scroll 600; scroll 600; scroll 600"`, adding steps by page length; recording conditions above |
| Point out problems to the user: draw boxes and numbers on elements | `--mark "1=.page-head .btn; 2=.toggle-row"` |
| See one transition clearly | `--frames 8 --steps "click .open"`, timed sequence images only; recording conditions above |
| Stitch several images into one comparison page, no page needed | `--stitch a.png --label before --stitch b.png --label after` |
| Unify scale by a shared element and crop the same region | `--stitch a.png --match-width 240 --stitch b.png --match-width 300 --crop "0,0,800,600"`; the first image's element width is the standard, crop coordinates apply after scaling; with known factors use `--scale` per image instead; full syntax in `--help` |

Batch real views or named action groups to produce named PNGs and one `report.json`, avoiding numbering clashes like `index-2.png` from separate runs; write no report-merging script. Used together, every view runs every action group.

Walk interactions from the real entry to the result: after saving, refresh or re-enter to read back; after a failure, recover to a retryable state; keep the matching screenshots or operation log; when it cannot be run, state it was not verified; browser division of labor as at the top. Full actions and output in `node <skill>/scripts/shoot.mjs --help`; when unsure add `--dry-run` first, which starts no browser. A timeout automatically reruns once with a longer limit; if it still fails, rerun with the command in the error.

Local relative paths and `file:///` addresses both keep query parameters and anchors, e.g. `"index.html?season=summer#top" --query "lang=en" --states idle,done`. File resolution, the `--root` boundary check and output file names use only the bare path. Merging keeps the address parameters first, then `--query` overrides same-named parameters (repeated values all kept), and finally `--states` overrides the state parameter; other parameters and the anchor stay. Quote the whole address when it contains `?`, `&` or `#`.

### Search and download real media

Run in the project working directory, and run the follow-up commands in the same directory, so the numbers in the search results connect:

```text
node <skill>/scripts/curate-media.mjs search "<keywords>" --kind texture --limit 6 --sheet --dir candidates
node <skill>/scripts/curate-media.mjs search "<one set of terms> | <another set of terms>" --sheet --dir candidates
node <skill>/scripts/curate-media.mjs preview V1,T2 --sheet --dir candidates
node <skill>/scripts/curate-media.mjs fetch C1,T2 --dir assets --sheet
node <skill>/scripts/curate-media.mjs fetch V3 --dir <directory for reference images that do not ship>
node <skill>/scripts/curate-media.mjs fetch T2 --maps all --resolution 1k --dir assets
```

`--kind` supports `all|texture|design|photo|blueprint|map|plate|science|video`. Sources include material libraries, museum and library collections in Europe, America and Japan, and NASA; see `--help` for which sources each category uses. `all` interleaves the sources; use `|` to search several sets of terms at once. Prefer English keywords; for East Asian subjects you may use Chinese or Japanese directly, and if Simplified Chinese finds nothing, try Traditional Chinese or the Japanese spelling.

Results are stored in `.curate-cache.json`, and the numbers persist across searches. Each item's `use` states its purpose: `page` can go into the page (CC BY/BY-SA needs attribution), `check` means look at the source page first, `reference` cannot go into the page; `--use page` keeps only the first kind.

`search --sheet` and `preview` produce a contact-sheet PNG with numbers, purpose and original size; read this image directly to choose, rather than going by titles alone. They also compute a `look` for each item (the colors on the four edges, whether it has a light paper background, which regions are clean enough to put text over, and so on) and produce an HTML contact sheet. `fetch --sheet` produces a local contact sheet and checks the real width and height and a full decode; for videos it captures the first frame as a poster automatically.

Textures download as 1k Diffuse by default; `--maps all` fetches the Diffuse, Roughness and OpenGL Normal JPGs and verifies size and MD5; for use and licensing see [media](media.md#real-textures-and-science-and-engineering-media). Downloads and posters are written to `SOURCES.md` in the same directory automatically; the older form `fetch "<URL>" --out assets/<file name> --note "source note"` still works. For all options see `node <skill>/scripts/curate-media.mjs --help`.

### Check the results

Look yourself before handing to review: is the default state fully loaded; did the masked version also cover the graphics? When evidence is wrong, re-capture first, then hand over. When the summary says a recording or sequence images disagree with screenshots, the static end state follows the screenshot; then look at that operation separately or add sequence images to check the transition. Sequence images can judge states and changes; they never prove feel at normal speed was verified. An empty WebGL screenshot is not evidence.

Prefer this screenshot tool for screenshots and evidence. When you really must write your own browser script (e.g. Puppeteer or Playwright), add `--use-mock-keychain --password-store=basic` to the launch arguments and use a temporary user data directory; otherwise macOS keeps popping up keychain authorization windows and interrupts the user.

Standard screenshots write hints into `report.json.lint` (`--thumb` skips them); fix them one by one:

- **Text contrast too low**: small text under 14px and input placeholder text <4.5:1, other text and filled text controls <3:1, large text <2.5:1. The real background includes pseudo-element backing; skipped when an image/video/canvas/background image/gradient makes it unclear.
- **Text smaller than 11px**: visible text of ≥2 characters and enabled text controls; sup/sub, SVG and transform-shrunk containers excepted. Font size ≤0px or plain text with no area skips small-text/contrast; hidden/disabled/non-text input controls are not checked.
- **Multi-line body line height too tight**: body text with ≥30 CJK characters, otherwise ≥60 characters, and height ≥1.8 lines; flagged when line height is <1.4× font size for CJK, <1.3× for Latin text.
- **First-screen content stuck transparent**: an entrance animation may not have fired.
- **Input font smaller than 16px on phones**: when the viewport is at most 480px wide, enabled text controls under 16px make iOS zoom the page on focus.
- **Too much grouping by borders**: the first screen has 4 or more separately bordered cards, or a bordered card holds 2 or more bordered sub-blocks (inputs, tables, images and overlays not counted). Group with whitespace, alignment, type size and background first; keep borders for clickable whole cards, inputs and panels that need to float.
- **Dialog action button outside the viewport**: an open dialog holds a form or input controls, and its submit button or last button is outside the viewport or clipped by the dialog's inner scroll area, so it needs scrolling to reach. Only found when `--steps` opens the dialog before capturing.

When the root width is >viewport+2px and neither html nor body is `overflow-x:hidden/clip`, `issues` reports "horizontal overflow: page width Xpx, viewport Ypx" alone, with up to 3 visible overflowing elements and how many px they exceed; clipped bleed and local carousels that do not widen the root document are excepted.

After clearing them, still look at the screenshots; non-visual problems such as 401/404 go in the delivery note; do not change business code.

The check gives false positives, for example real step numbers or labels that are truly needed; note a false positive in one line in the delivery notes. It only recognizes how things are written and cannot judge whether something looks good: once the hints are cleared, you still have to look at the screenshot yourself. When the check reports an error unrelated to the visuals, such as an API returning 401 or 404, record one line in the delivery notes, and do not change business code such as login or APIs just to make the check pass.

First screens in the direction-exploration stage have no interaction, so this section is not used; use it when building the full page after a direction is chosen. In existing projects, prefer the installed component library, icon library, style system and stack. For new projects choose the component base by user constraints, stack and main interactions: native controls, lightweight base components or a full component library all work; a full library is not forced; existing engineering or delivery conventions take precedence over the standalone HTML sample approach below.

Standalone samples add no build chain; implement real filtering, switching and detail interactions with native script or a lightweight library. Local dependencies of the formal entry HTML go into a `vendor/` folder in the same directory and are referenced from there; only process samples and their dependencies go in the task directory.
