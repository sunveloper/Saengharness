#!/usr/bin/env node
// Screenshots, screen recordings and basic checks for design mockups. Needs only Node 22+ and a local Chrome / Chromium / Edge.
// Usage: see references/tools.md; `node shoot.mjs --help` prints the same text.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { basename, dirname, extname, isAbsolute, join, parse, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

import { createChrome } from "./chrome.mjs";

const HELP = `Common commands:
  node scripts/shoot.mjs page.html --size desktop --out shots
  node scripts/shoot.mjs page.html --size desktop --steps "click .nav button; wait 300" --out shots
  node scripts/shoot.mjs page.html --size desktop --frames 8 --steps "send: click text=Send" --out evidence

Usage: node shoot.mjs <page URL, file, manifest.json or directory> [...] [options]
Several local HTML files may also be comma-separated; multiple targets share one server and browser, and a labeled sheet.png is produced by default.

  --out <dir>          output directory, default ./shots
  --root <dir>         static server root for local pages, inferred from the page and cwd by default; use the project root for shared assets
  --size <size,...>     default 390x844; desktop=1440x900, phone/mobile=390x844, numeric sizes can be mixed in
  --states <a,b,...>    open each with ?state=<name> in turn and take one shot per state; use only when the page already reads this parameter; for screens after interaction use --steps
  --param <name>        state parameter name, default state
  --query <query>    add parameters to the URL, e.g. --query "a=1&b=2"; can be combined with --states
  --zoom <factor,...>     default 1; e.g. --zoom 1,2 produces one set per factor; with --evidence it overrides the default screenshot factor
  --full                capture the full page, default is the viewport only; warns to capture the viewport when the page scrolls in an inner container or has a fixed shell pinned to the viewport
  --selector <selector>   capture only the matched element's area, scrolled into view automatically; not combined with --full, --record, --frames, --motion, --entry, --evidence
  --thumb               quick thumbnail: captures the viewport at 0.5x resolution, shortens waits and skips readability checks
  --mask                also capture a version with all text masked out
  --sheet               stitch the states into a side-by-side sheet; with --mask also stitch the masked version
  --no-sheet            do not auto-generate sheet.png for multi-target captures
  --mark "1=<selector>;..." draw boxes and numbers on the matched elements and also output a marked version; numbered in order when no number is given
  --steps "<actions>"      may be repeated, each group starts from a freshly reopened page; a group name (any text plus a colon) may precede it: "edit and save: click .save"
  --record              record each group and keep three frames of the last changing action; an unnamed group uses record.mp4, motion-start/mid/end.jpg
  --entry               with --record or --frames, start grabbing frames before opening the page to catch the first entrance
  --hold <ms>         how long to keep recording after the actions end, default 1200
  --motion              probe motion on first entry, action feedback, first-screen scroll and scrolling from top to bottom; scrolling is skipped on a single-screen page
  --evidence            collect in one run the state screenshots, side-by-side sheet and masked sheet, a 2x shot of the first state, motion probe,
                        first-entrance screen recording and one screen recording per action group; an explicit --zoom captures every state at those factors; continues if one item fails
  --compare <reference>    compare the screenshot with a png/jpg/webp reference: four-panel comparison and a 3x3 grid difference report
  --wait <ms>         wait after page load, default 400; screenshots also wait for finite animations, up to 2 seconds
  --timeout-scale <factor> loosen protocol, launch and encoding timeouts overall, e.g. --timeout-scale 2; default 1
  --dry-run             only check option and action syntax, print the parsed JSON, do not launch a browser
  --stitch <image>       stitch images, no page needed: may be repeated, each followed by an optional --label <caption>; outputs stitch.png, --columns <count> default 2
  --match-width <px>    after each --stitch, the pixel width of the same shared element in that original image; scaled to the first image's element width; every image needs one
  --scale <factor>      after --stitch, scale that image explicitly; unset ones are 1; not mixed with --match-width
  --crop <x,y,w,h>      after stitch scaling, crop the same rectangle from each image's top-left; written once globally, excludes labels, errors when it exceeds any image
  --frames <count>      output only motion[-group]-sequence.png: 2–120 evenly spaced frames with timestamps, no video encoding; add --record to also output video
                        at most 4 columns by default, change with --columns; --evidence with --frames also uses sequence images instead of video

Side-by-side at one scale (quote image paths that contain spaces):
  node scripts/shoot.mjs --stitch ref.png --match-width 240px --label Reference --stitch shot.png --match-width 300 --label Current --crop "0,0,800,600" --out shots
  node scripts/shoot.mjs --stitch ref.png --scale 1 --stitch shot.png --scale 80% --crop "0 0 800 600" --out shots
  --match-width measures a shared element in the original image, not the whole image width; the tool does not detect elements.
  --scale accepts 0.8, 0.8x, 80% or 4/5; --crop accepts comma, space or × separators, values may carry px.
  Scale is unified first, then cropped by --crop, then the whole set shrinks together to preview size; images are never stretched to equal widths one by one.
  Without --match-width / --scale / --crop the old stitch behavior stays: each image shrinks proportionally on its own. report.json records the actual scale and crop.

Action syntax (separated by semicolons; semicolons inside quotes, square brackets and parentheses are not split):
  click <selector> | hover <selector> | dblclick <selector> | waitfor <selector>
  drag <selector> <dx> <dy>, e.g. drag .tiles .paper 240 0
  type <selector> <text>, e.g. type [aria-label="Message box"] "hello world"
  type inserts text at the current cursor; fill clears the existing content first, then enters the text and fires input and change.
  fill <selector> <text>, e.g. fill #message "hello world"
  For type and fill the selector is the first word; a descendant selector can be quoted: fill ".form input" hello
  select <selector> <value or visible text>, e.g. select #country "China"
  key <key or key combo>, e.g. key ControlOrMeta+A; macOS uses Meta, others use Control
  scroll <dy> | wait <time>, e.g. wait450, wait 450ms, wait 0.5s
  waitfor waits up to 5 seconds for the element to appear and be visible.
  Aliases: doubleclick=dblclick, press=key, sleep=wait.

Selector syntax (shared by actions and --mark):
  CSS: click .nav button:nth-child(3), click [aria-label="Send money"], no outer quotes needed
  Text: click text=More or click text="Send money"; exact text is tried first, then containing text
  Containing text: click button:has-text("Undo"), single or double quotes; without CSS it searches all elements
  Exact text: click button:text-is("Save"); quotes inside the parentheses are optional
  Match index: click ".item >> nth=1", starting from 0; numeric attribute values [data-select=0842] are quoted automatically
  Selectors search the main document only, not iframes or Shadow DOM; when nothing is found the number of iframes and open shadow roots is reported.

Options can be written as --name=value or --name value; switches take no value. Duplicate states, sizes and factors are de-duplicated; file name conflicts get a number appended automatically.
Numeric options --hold, --wait, --zoom, --timeout-scale, --match-width, --scale may also be joined, e.g. --hold1000, --scale0.8.
When several elements match, the first visible one is used; if matches exist but are hidden, the reason is given along with a way to write a visible element.
Before click, double-click and hover the center point is checked for occlusion and disabled state; hints go into the output and the issue summary in report.json, the action still runs and the exit code is unchanged.
A single screenshot waits at most 90 seconds; other CDP requests wait 30 seconds by default.
If launching, connecting to the browser or a CDP request times out, the whole run is retried once with doubled limits and a retry note is printed.
If a screenshot still times out after the rerun, later items continue and the exit code is 1; other protocol timeouts or an unexpected browser disconnect exit.
For multi-item commands, progress is printed to stderr after each item; stdout remains the final summary.
Each image is checked for console errors, horizontal overflow and images that failed to load; details go into report.json;
Readability and rendering hints go into the lint field: text contrast, too-small text, too-tight line height, content stuck transparent,
inputs under 16px on phones, unreachable action buttons in an open dialog, too much grouping by borders. Recording needs ffmpeg; without it only frames are kept.

Used together with --states:
  A normal screenshot runs every --steps group in every state; the motion probe and action recordings start only from the first state and first size,
  --evidence records each group once, not once per state.
  --evidence produces a 2x shot only for the first state by default; write --zoom 1,2 or --zoom 2 to get it for every state,
  which nearly doubles the files; do this only when every state needs enlarged detail checks or high-resolution deliverables.

Output files (written to --out):
  <state>.png, masked version <state>-masked.png, marked version <state>-marked.png, side-by-side sheets sheet.png and sheet-masked.png,
  restoration comparison <state>-compare.png (the four panels are reference, current, overlay and difference heat map). Each factor gets its own set; 2x file names carry @2x.
  @2x is the same viewport captured at 2x pixel density; the page layout is unchanged, it is not a reflow at 200% zoom.
  Screen recording: a single unnamed group gives record.mp4 and motion-start/mid/end.jpg; named or multiple groups give record-<safe group name>.mp4
  and motion-<safe group name>-start/mid/end.jpg; the first entrance gives record-entry.mp4 and motion-entry-start/mid/end.jpg.
  Characters illegal in file names are replaced with hyphens in group names, whitespace becomes hyphens, and duplicate file names get a number; --help and report.json keep the original group name.
  The top level of report.json is an array; each element is the result of one image or one check; lint, motion and issues live inside each element. Structure sketch:
  [{"file":"idle.png","lint":[],"issues":[]},
   {"file":"motion-probe","motion":{},"issues":[]}]

How screen recordings are sampled:
  For an action recording the start frame is taken just before the last click, dblclick, drag, type, fill, select or key is dispatched,
  the middle frame at the midpoint of that action's feedback, and the end frame when the hold ends; wait, hover and scroll do not change the sampled action.
  The three entrance frames run from the first appearance of content until it is stable; a plain recording without actions takes the start, middle and end of the whole clip.
  Each frame's file name and time are in frames.start/mid/end of report.json, and the recording length is in durationMs.
  When the motion itself is under 3 seconds, a recording shorter than 3 seconds is normal.
  When the last recorded frame differs clearly from the screenshot taken at the end, the summary and warnings in report.json carry a warning,
  and the end screenshot is used to fill in the video's last frame; the still final state is then whatever motion-<group name>-end.jpg shows, and the transition cannot be judged as passing from it.

Other:
  --compare: set --size to the reference image's logical size first, e.g. a 2x image 2880 wide uses 1440;
  the difference ratio only helps pick which block to fix first and see whether a change reduced the difference; it is not a fidelity score.
  --motion only tells whether something moved and by how much: no animation on first entry, no feedback to an action, or no change while scrolling top to bottom is recorded as an issue;
  without --steps, if the motion is triggered by an interaction such as a click, the hint says --steps is needed to detect it;
  the scroll check is skipped when the page cannot scroll; animation inside Canvas and WebGL may go undetected, so trust the screen recording.
  Local files are opened through a temporary server listening on localhost only; quote the URL when it contains ? or &, or use --query instead.
  WebGL pages fall back to software rendering on machines without a GPU; a canvas that fails to create a drawing context is recorded as an issue, and the screenshot is then blank.`;

function fail(message) { console.error(`shoot: ${message}`); process.exit(1); }
const STITCH_EXAMPLE = 'node scripts/shoot.mjs --stitch ref.png --match-width 240 --stitch shot.png --match-width 300 --crop "0,0,800,600" --out shots';
const SCALE_EXAMPLE = 'node scripts/shoot.mjs --stitch ref.png --scale 1 --stitch shot.png --scale 80% --out shots';
function stitchNumber(value, key) {
  let text = value.trim().toLowerCase(), factor = 1;
  const example = key === "scale" ? SCALE_EXAMPLE : STITCH_EXAMPLE;
  if (key === "scale") {
    if (text.endsWith("%")) { factor = .01; text = text.slice(0, -1).trim(); }
    else text = text.replace(/\s*(?:x|×|\u500d)$/, "").trim(); // \u500d: CJK "times" suffix accepted as input
  } else text = text.replace(/\s*px$/, "").trim();
  const number = /^(?:\d+(?:\.\d*)?|\.\d+)$/;
  const parts = key === "scale" ? text.split("/").map((part) => part.trim()) : [text];
  const n = parts.every((part) => number.test(part)) && parts.length <= 2 ? Number(parts[0]) / (parts.length === 2 ? Number(parts[1]) : 1) * factor : NaN;
  if (!Number.isFinite(n) || n <= 0) fail(`--${key} needs a positive number, got ${value}; e.g. ${example}`);
  return n;
}
function stitchCrop(value) {
  const parts = value.trim().replace(/(\d)\s*px(?=\s|[,\uff0cx×)\]]|$)/gi, "$1").replace(/^[[(]\s*|\s*[\])]$/g, "").trim().split(/[\s,\uff0cx×]+/i); // \uff0c: fullwidth comma accepted as input
  const numbers = parts.map(Number);
  if (parts.length !== 4 || parts.some((part) => !/^(?:\d+(?:\.\d*)?|\.\d+)$/.test(part)) || numbers.some((n) => !Number.isFinite(n)) || numbers[2] <= 0 || numbers[3] <= 0) {
    fail(`--crop needs non-negative x, y and positive width, height, got ${value}; e.g. ${STITCH_EXAMPLE}`);
  }
  const [x, y, width, height] = numbers;
  return { x, y, width, height };
}
function distance(a, b) {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 0; i < a.length; i++) {
    const next = [i + 1];
    for (let j = 0; j < b.length; j++) next.push(Math.min(next[j] + 1, row[j + 1] + 1, row[j] + (a[i] !== b[j])));
    row = next;
  }
  return row[b.length];
}
const closest = (word, choices) => [...choices].sort((a, b) => distance(word, a) - distance(word, b))[0];
const ACTIONS = ["click", "hover", "dblclick", "drag", "type", "fill", "select", "waitfor", "key", "scroll", "wait"];
const ALIASES = { doubleclick: "dblclick", press: "key", sleep: "wait" };
const unquote = (s) => /^(["'])[\s\S]*\1$/.test(s) ? s.slice(1, -1).replace(/\\(["'\\])/g, "$1") : s;
// Split only outside quoted strings and selector brackets. Preserve the source for diagnostics.
function splitOutside(text, words = false) {
  const parts = []; let start = 0, quote = null, outerQuote = null, stack = [];
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === "\\") { i++; continue; }
    // Outer quotes around a selector may contain attribute quotes, even unescaped ones.
    if (outerQuote) {
      if (!quote && !stack.length && c === outerQuote) { outerQuote = null; continue; }
      if (quote) { if (c === quote) quote = null; continue; }
      if (c === "[" || c === "(") { stack.push(c); continue; }
      if (c === "]" || c === ")") { stack.pop(); continue; }
      if (stack.length && (c === '"' || c === "'")) quote = c;
      continue;
    }
    if (quote) { if (c === quote) quote = null; continue; }
    const quoteStarts = (c === '"' || c === "'") && (i === 0 || /[\s=(]/.test(text[i - 1]));
    const prefix = text.slice(start, i).trim();
    const selectorQuote = words ? !parts.length && !prefix :
      /^(?:click|hover|dblclick|doubleclick|drag|type|fill|select|waitfor)$/.test(prefix) || /^(?:\d+\s*=\s*)?$/.test(prefix);
    if (quoteStarts) { if (selectorQuote) outerQuote = c; else quote = c; continue; }
    if (c === "[" || c === "(") stack.push(c);
    else if (c === "]" || c === ")") {
      if (stack.pop() !== (c === "]" ? "[" : "(")) throw new Error(`Unpaired bracket, got ${text}; e.g. click [aria-label="Send money"]`);
    } else if (!stack.length && (words ? /\s/.test(c) : c === ";")) {
      if (text.slice(start, i).trim()) parts.push(text.slice(start, i).trim());
      start = i + 1;
    }
  }
  if (quote || outerQuote || stack.length) throw new Error(`Unpaired quote or bracket, got ${text}; e.g. click [aria-label="Send money"]`);
  if (text.slice(start).trim()) parts.push(text.slice(start).trim());
  return parts;
}
function parseSelector(source) {
  const value = unquote(source.trim());
  if (!value) throw new Error(`Missing selector, got ${source}; e.g. click .open`);
  if (value.startsWith("text=")) return { kind: "text", value: unquote(value.slice(5).trim()) };
  const m = value.match(/^(.*):has-text\(\s*(["'])([\s\S]*)\2\s*\)$/);
  if (m) return { kind: "has-text", css: m[1].trim() || "*", value: unquote(m[2] + m[3] + m[2]) };
  return { kind: "css", value };
}
function parseSteps(text) {
  let name = null;
  let quote = null, stack = [], split = null;
  const actions = [...ACTIONS, ...Object.keys(ALIASES)];
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === "\\") { i++; continue; }
    if (quote) { if (c === quote) quote = null; continue; }
    if (c === '"' || c === "'") { quote = c; continue; }
    if (c === "[" || c === "(") { stack.push(c); continue; }
    if (c === "]" || c === ")") { stack.pop(); continue; }
    if (stack.length || c !== ":" || !/\s/.test(text[i + 1] || "")) continue;
    const prefix = text.slice(0, i).trim(), rest = text.slice(i + 1).trimStart();
    const first = rest.match(/^(\S+)/)?.[1] || "";
    const action = ALIASES[first] || first.replace(/^(wait|sleep)\d[\s\S]*$/, "$1");
    if (prefix && (ACTIONS.includes(action) || actions.some((item) => distance(first, item) <= 2))) split = { prefix, rest };
  }
  if (split) { name = split.prefix; text = split.rest; }
  const steps = splitOutside(text).map((raw, i) => {
    const m = raw.match(/^(\S+)(?:\s+([\s\S]*))?$/);
    let action = ALIASES[m[1]] || m[1], tail = m[2] || "";
    if (/^(wait|sleep)\d/.test(action)) { tail = action.replace(/^(wait|sleep)/, ""); action = "wait"; }
    const bad = (example) => { throw new Error(`Step ${i + 1} has invalid action arguments, got ${raw}; e.g. ${example}`); };
    if (!ACTIONS.includes(action)) throw new Error(`Step ${i + 1} has an unknown action, got ${raw}; did you mean ${closest(action, [...ACTIONS, ...Object.keys(ALIASES)])}? All actions: ${ACTIONS.join(", ")}; aliases: ${Object.keys(ALIASES).join(", ")}`);
    const step = { action, raw, params: {} };
    if (["click", "hover", "dblclick", "waitfor"].includes(action)) {
      if (!tail) bad(`${action} .open`);
      step.selector = parseSelector(tail);
    } else if (action === "drag") {
      const match = tail.match(/^([\s\S]+?)\s+([+-]?(?:\d+(?:\.\d*)?|\.\d+))\s+([+-]?(?:\d+(?:\.\d*)?|\.\d+))$/);
      if (!match) bad("drag .tiles .paper 240 0");
      step.selector = parseSelector(match[1]); step.params = { dx: +match[2], dy: +match[3] };
    } else if (["type", "fill", "select"].includes(action)) {
      const tokens = splitOutside(tail, true);
      if (tokens.length < 2) bad(`${action} #field "hello world"`);
      step.selector = parseSelector(tokens[0]);
      step.params = action === "select" ? { value: unquote(tail.slice(tokens[0].length).trim()) } : { text: unquote(tail.slice(tokens[0].length).trim()) };
    } else if (action === "wait") {
      const match = tail.match(/^(\d+(?:\.\d+)?)(ms|s)?$/);
      if (!match) bad("wait 450ms");
      step.params = { ms: +match[1] * (match[2] === "s" ? 1000 : 1) };
    } else if (action === "scroll") {
      if (!tail || !Number.isFinite(Number(tail))) bad("scroll -400");
      step.params = { dy: +tail };
    } else {
      const keys = unquote(tail).split("+");
      const mods = keys.slice(0, -1);
      if (!tail || /\s/.test(tail) || mods.some((k) => !["Alt", "Control", "Meta", "Shift", "ControlOrMeta"].includes(k)) || !keys.at(-1)) bad("key ControlOrMeta+A");
      step.params = { key: keys.at(-1), modifiers: mods };
    }
    return step;
  });
  return { name, steps };
}
const args = process.argv.slice(2);
if (!args.length || args.includes("--help") || args.includes("-h")) { console.log(HELP); process.exit(args.length ? 0 : 1); }
const opt = { out: "shots", size: "390x844", param: "state", zoom: "1", hold: "1200", wait: "400" };
const options = [...HELP.matchAll(/^  (--\S+)/gm)].map((m) => m[1]);
options.push("--label", "--columns", "--frames");
const booleanOptions = new Set(["full", "thumb", "mask", "sheet", "record", "motion", "entry", "evidence", "dry-run", "force", "no-sheet"]);
const flags = new Set(), stepsInputs = [], positional = [], suppliedOptions = new Set(), stitchInputs = [];
let lastFlag = null;
for (let i = 0; i < args.length; i++) {
  // Only numeric options accept a glued value; --out123 and switches keep their old errors.
  const gluedNumber = args[i].match(/^(--(?:hold|wait|zoom|timeout-scale|columns|frames|match-width|scale))((?:\d|\.\d)[\s\S]*)$/);
  const a = gluedNumber ? `${gluedNumber[1]}=${gluedNumber[2]}` : args[i];
  if (a.startsWith("--")) {
    const equal = a.indexOf("="), option = equal < 0 ? a : a.slice(0, equal), key = option.slice(2);
    if (!options.includes(option) && key !== "force") {
      const glued = options.find((o) => a.startsWith(o) && /^\d/.test(a.slice(o.length)));
      const suggestion = glued ? `${glued} ${a.slice(glued.length)}` : closest(option, options);
      const examples = { out: "shots", size: "desktop", states: "idle,done", param: "state", query: '"a=1&b=2"', zoom: "1,2", mark: '"1=.open"', steps: '"click .open"', hold: "1000", compare: "ref.png", wait: "400", stitch: "before.png", label: '"Before"', columns: "2", frames: "8", "match-width": "240", scale: "80%", crop: '"0,0,800,600"' };
      const example = glued ? suggestion : `${suggestion}${examples[suggestion.slice(2)] ? " " + examples[suggestion.slice(2)] : ""}`;
      fail(`Unknown option ${a}; did you mean ${example}?\nAvailable options: ${options.join(" ")}`);
    }
    if (booleanOptions.has(key)) {
      if (equal >= 0) fail(`${option} takes no argument, got ${a}; e.g. ${option}`);
      flags.add(key); lastFlag = option;
    } else {
      lastFlag = null;
      if (equal < 0 && (i + 1 >= args.length || args[i + 1].startsWith("--"))) {
        const example = { stitch: "--stitch before.png --stitch after.png --out shots", label: '--stitch before.png --label "Before"', columns: "--stitch before.png --columns 2", frames: "page.html --record --frames 8", "match-width": STITCH_EXAMPLE, scale: SCALE_EXAMPLE, crop: STITCH_EXAMPLE }[key];
        fail(`${option} needs a value${example ? `, got ${a}; e.g. ${example}` : ""}`);
      }
      const value = equal < 0 ? args[++i] : a.slice(equal + 1);
      if (!value) fail(`${option} needs a value, got ${a}; e.g. ${{ "match-width": STITCH_EXAMPLE, scale: SCALE_EXAMPLE, crop: STITCH_EXAMPLE }[key] || `${option} value`}`);
      suppliedOptions.add(key);
      if (key === "steps") stepsInputs.push(value);
      else if (key === "stitch") stitchInputs.push({ path: value });
      else if (key === "label") {
        if (!stitchInputs.length || stitchInputs.at(-1).label !== undefined) fail(`--label must follow a --stitch image, got ${a} ${value}; e.g. --stitch before.png --label "before" --stitch after.png --label "after"`);
        stitchInputs.at(-1).label = value;
      } else if (key === "match-width" || key === "scale") {
        const image = stitchInputs.at(-1), field = key === "match-width" ? "matchWidth" : "scale";
        if (!image || image[field] !== undefined) fail(`--${key} must follow a --stitch image and appear once per image, got ${a} ${value}; e.g. ${key === "scale" ? SCALE_EXAMPLE : STITCH_EXAMPLE}`);
        image[field] = stitchNumber(value, key);
      } else if (key === "crop") {
        if (opt.crop !== undefined) fail(`--crop is one region shared by all images, write it once, got ${value}; e.g. ${STITCH_EXAMPLE}`);
        opt.crop = stitchCrop(value);
      } else opt[key] = value;
    }
  } else {
    if (stitchInputs.length) fail(`Stitching needs no page; every image needs its own --stitch, got ${a}; e.g. --stitch before.png --label "before" --stitch after.png --label "after" --columns 2 --out shots`);
    if (lastFlag === "--motion" && /^(?:[.#\[]|text=)|:has-text\(/.test(a)) fail(`--motion takes no argument, got --motion and ${a}; put the action to probe in --steps, e.g. --motion --steps "click ${a}"`);
    if (positional.length && !/^(?:https?:|file:)|\.html?(?:[?#,]|$)|(?:^|[\\/])manifest\.json$/i.test(a) && !existsSync(a)) fail(`page address conflicts with an extra argument, got ${positional[0]} and ${a}${lastFlag ? `; ${lastFlag} takes no value` : ""}; e.g. page.html --steps "click .open"`);
    // Selector-like extras after a switch are never page targets.
    if (lastFlag && /^(?:[.#\[]|text=)/.test(a) && !/\.html?(?:[?#]|$)/i.test(a) && !existsSync(a)) fail(`${lastFlag} takes no value, got ${lastFlag} and ${a}; e.g. page.html ${lastFlag}`);
    positional.push(a); lastFlag = null;
  }
}
// Expand explorer inputs before dry-run, without requiring ordinary page paths to exist.
let batchMode = positional.length > 1;
// The file system receives only paths; query and anchor stay on the static server URL and never take part in realpath/root/file-name computation.
const localAddress = (value, base = process.cwd()) => {
  if (/^file:\/\//i.test(value)) {
    const url = new URL(value);
    return { path: fileURLToPath(url), search: url.search, hash: url.hash };
  }
  // Plain paths may have # or ? in directory/file names. Match the real file first, then search from right to left
  // for an existing path prefix, so symbols in directory names are not mis-split into a query or anchor.
  const literal = resolve(base, value);
  if (existsSync(literal)) return { path: literal, search: "", hash: "" };
  for (let i = value.length - 1; i >= 0; i--) {
    if (value[i] !== "?" && value[i] !== "#") continue;
    const path = resolve(base, value.slice(0, i));
    if (!existsSync(path)) continue;
    const suffix = value.slice(i).match(/^(\?[^#]*)?(#.*)?$/s);
    if (suffix) return { path, search: suffix[1] || "", hash: suffix[2] || "" };
  }
  const [, path, search = "", hash = ""] = value.match(/^([^?#]*)(\?[^#]*)?(#.*)?$/s);
  return { path: resolve(base, path), search, hash };
};
const localPath = (value) => localAddress(value).path;
function expandTarget(value) {
  if (/^https?:\/\//i.test(value)) return [{ target: value }];
  let path;
  try { path = localPath(value); } catch { fail(`File not found: ${value}`); }
  if (!existsSync(path) && value.includes(",") && value.split(",").every((p) => /\.html?(?:[?#].*)?$/i.test(p.trim()))) {
    batchMode = true;
    return value.split(",").flatMap((p) => expandTarget(p.trim()));
  }
  if (existsSync(path) && statSync(path).isDirectory()) {
    if (existsSync(join(path, "manifest.json"))) return expandTarget(join(path, "manifest.json"));
    if (existsSync(join(path, "index.html"))) return [{ target: value }];
    batchMode = true;
    const pages = readdirSync(path, { withFileTypes: true }).filter((p) => p.isFile() && /\.html$/i.test(p.name) && p.name.toLowerCase() !== "style-explorer.html").map((p) => p.name).sort();
    if (!pages.length) fail(`No candidate HTML found in directory: ${value}`);
    return pages.flatMap((page) => expandTarget(join(path, page)));
  }
  if (basename(path).toLowerCase() === "manifest.json") {
    batchMode = true;
    let manifest;
    try { manifest = JSON.parse(readFileSync(path, "utf8")); }
    catch (error) { fail(`Cannot read manifest: ${value} (${error.message})`); }
    if (!Array.isArray(manifest.candidates)) fail(`manifest has no candidates array: ${value}`);
    const candidates = manifest.candidates.filter((c) => c && (!c.kind || c.kind === "html") && typeof c.source === "string" && /\.html?(?:[?#].*)?$/i.test(c.source) && !/^[a-z][a-z\d+.-]*:/i.test(c.source));
    if (!candidates.length) fail(`No local HTML candidate found in manifest: ${value}`);
    return candidates.map((c) => {
      const { path: file, search, hash } = localAddress(c.source, dirname(path));
      return { target: file + search + hash, id: c.id, name: c.name };
    });
  }
  return [{ target: value }];
}
const targets = positional.flatMap(expandTarget);
const target = targets[0]?.target;
// IDs become filenames only after removing separators and reserved path components.
const targetStem = (candidate) => {
  const path = /^https?:\/\//i.test(candidate.target) ? new URL(candidate.target).pathname : localPath(candidate.target);
  const source = candidate.id || basename(path, extname(path));
  return String(source).replace(/[<>:"/\\|?*\x00-\x1f]/g, "-").replace(/^[. ]+|[. ]+$/g, "") || "page";
};
const stitching = stitchInputs.length > 0;
if (opt.crop !== undefined && !stitching) fail(`--crop needs --stitch images, got ${args.join(" ")}; e.g. ${STITCH_EXAMPLE}`);
if (!target && !stitching) {
  if (opt.frames !== undefined || opt.columns !== undefined) fail(`Missing page or stitch input, got ${args.join(" ")}; e.g. page.html --record --frames 8 --columns 4, or --stitch before.png --stitch after.png --columns 2`);
  fail("Missing page URL or file.");
}
if (stitching) {
  const incompatible = [...suppliedOptions].filter((key) => !["stitch", "label", "columns", "out", "timeout-scale", "match-width", "scale", "crop"].includes(key));
  if (target || incompatible.length || [...flags].some((key) => key !== "dry-run" && key !== "force")) fail(`Stitching needs no page or screenshot/recording options, got ${target || incompatible.map((key) => "--" + key).join(", ") || [...flags].join(", ")}; e.g. --stitch before.png --label "before" --stitch after.png --label "after" --columns 2 --out shots`);
  for (const [i, image] of stitchInputs.entries()) {
    try { if (!statSync(image.path).isFile()) throw new Error("not a file"); }
    catch { fail(`Stitch image ${i + 1} does not exist or is not a file, got ${image.path}; e.g. --stitch before.png --label "before" --out shots`); }
  }
  if (stitchInputs.some((image) => image.matchWidth !== undefined)) {
    if (stitchInputs.some((image) => image.scale !== undefined)) fail(`--match-width and --scale cannot be mixed, got both scale declarations; e.g. ${STITCH_EXAMPLE}; or ${SCALE_EXAMPLE}`);
    if (stitchInputs.some((image) => image.matchWidth === undefined)) fail(`with --match-width every image must declare the shared element width, got an image without one; e.g. ${STITCH_EXAMPLE}`);
  }
}
if (opt.frames !== undefined && (!/^\d+$/.test(opt.frames) || !Number.isSafeInteger(+opt.frames) || +opt.frames < 2 || +opt.frames > 120)) fail(`--frames needs an integer from 2 to 120, got ${opt.frames}; e.g. page.html --record --frames 8`);
const captureMotion = flags.has("record") || opt.frames !== undefined;
if (opt.columns !== undefined && (!/^\d+$/.test(opt.columns) || !Number.isSafeInteger(+opt.columns) || +opt.columns < 1)) fail(`--columns needs a positive integer, got ${opt.columns}; e.g. --stitch before.png --stitch after.png --columns 2`);
if (opt.columns !== undefined && !stitching && opt.frames === undefined) fail(`--columns needs --stitch or --frames, got --columns ${opt.columns}; e.g. page.html --record --frames 8 --columns 4`);
if (flags.has("thumb")) {
  const badThumb = [...["full", "mask", "record", "motion", "entry", "evidence"].filter((k) => flags.has(k)).map((k) => "--" + k), ...(opt.frames !== undefined ? ["--frames"] : []), ...(opt.mark ? ["--mark"] : []), ...(opt.compare ? ["--compare"] : [])];
  if (badThumb.length) fail(`--thumb is only for quick thumbnails and is not combined with ${badThumb.join(", ")}, got ${badThumb.join(", ")}; e.g. page.html --size desktop --thumb --out shots`);
  if (!suppliedOptions.has("wait")) opt.wait = "150";
}
const notices = [];
function deduplicate(values, key, label) {
  const seen = new Set(), removed = [];
  const unique = values.filter((value) => {
    const id = key(value); if (seen.has(id)) { removed.push(id); return false; } seen.add(id); return true;
  });
  if (removed.length) notices.push(`${label} de-duplicated: ${[...new Set(removed)].join(", ")}`);
  return unique;
}
let groups, sizes, zooms, marks, selector = null;
if (opt.selector) {
  const conflicts = [...["full", "record", "motion", "entry", "evidence"].filter((key) => flags.has(key)), ...(opt.frames !== undefined ? ["frames"] : [])];
  if (conflicts.length) fail(`--selector is not combined with ${conflicts.map((key) => "--" + key).join(", ")}`);
}
try {
  selector = opt.selector ? parseSelector(opt.selector) : null;
  groups = stepsInputs.map(parseSteps);
  const names = groups.map((g, i) => g.name || (groups.length > 1 ? String(i + 1) : ""));
  if (new Set(names).size !== names.length) throw new Error(`Duplicate action group names, got ${names.join(", ")}; e.g. --steps "open: click .open" --steps "send: click .send"`);
  const usedGroupFiles = new Set();
  const safeGroupFile = (value) => {
    let stem = String(value).trim().replace(/[<>:"/\\|?*\x00-\x1f\x7f]/g, "-").replace(/\s+/g, "-")
      .replace(/^[. ]+|[. ]+$/g, "").replace(/[. ]+$/g, "");
    let bytes = 0;
    stem = Array.from(stem).filter((character) => {
      bytes += Buffer.byteLength(character);
      return bytes <= 120;
    }).join("");
    if (!stem) stem = "group";
    if (/^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$/i.test(stem)) stem = `_${stem}`;
    const base = stem; let n = 2;
    while (usedGroupFiles.has(stem.toLowerCase())) stem = `${base}-${n++}`;
    usedGroupFiles.add(stem.toLowerCase());
    return stem;
  };
  groups.forEach((g, i) => { g.reportName = names[i]; g.id = names[i] ? safeGroupFile(names[i]) : ""; });
  sizes = opt.size.split(",").map((s) => {
    const value = ({ desktop: "1440x900", phone: "390x844", mobile: "390x844" })[s.trim()] || s.trim();
    const m = value.match(/^(\d+)x(\d+)$/);
    if (!m || +m[1] < 1 || +m[2] < 1) throw new Error(`Invalid size, got ${s}; e.g. --size desktop,390x844`);
    return { w: +m[1], h: +m[2] };
  });
  zooms = opt.zoom.split(",").map((s) => {
    const n = Number(s); if (!Number.isFinite(n) || n <= 0) throw new Error(`Invalid zoom factor, got ${s}; e.g. --zoom 1,2`); return n;
  });
  sizes = deduplicate(sizes, (s) => `${s.w}x${s.h}`, "sizes");
  zooms = deduplicate(zooms, String, "zoom factors");
  for (const key of ["hold", "wait"]) if (!/^\d+(?:\.\d+)?$/.test(opt[key])) throw new Error(`--${key} needs a number of milliseconds, got ${opt[key]}; e.g. --${key} 1000`);
  if (opt["timeout-scale"] !== undefined && (!Number.isFinite(Number(opt["timeout-scale"])) || Number(opt["timeout-scale"]) < 1)) throw new Error(`Invalid timeout scale, got ${opt["timeout-scale"]}; e.g. --timeout-scale 2`);
  marks = (opt.mark ? splitOutside(opt.mark) : []).map((s, i) => {
    const m = s.match(/^(\d+)\s*=\s*(.+)$/);
    return { label: m ? m[1] : String(i + 1), selector: parseSelector(m ? m[2] : s) };
  });
} catch (error) { fail(error.message); }
const timeoutScale = Number(opt["timeout-scale"] || 1);
const timeoutMs = (ms) => Math.min(2147483647, ms * timeoutScale);
const quoteArg = (value) => "'" + String(value).replaceAll("'", "'\\''") + "'";
const retryCommand = `node ${quoteArg(resolve(process.argv[1]))} ${stitching ? args.map(quoteArg).join(" ") : quoteArg(target)} --timeout-scale 2`;
let currentRetryCommand = retryCommand;
const slowHint = () => `Many tasks running at once can slow this down; try rerunning it alone first: ${currentRetryCommand}`;
const states = deduplicate(opt.states ? opt.states.split(",").map((s) => s.trim()).filter(Boolean) : [null], String, "states");
if (!states.length) fail(`--states has no state, got ${opt.states}; e.g. --states idle,done`);
const stateIds = states.map((s, i) => !s ? "page" : /^[A-Za-z0-9_-]{1,80}$/.test(s) ? s : `state-${i + 1}-${createHash("sha256").update(s).digest("hex").slice(0, 12)}`);
const refImage = opt.compare ? resolve(opt.compare) : null;
if (refImage && !existsSync(refImage)) fail(`Reference image not found: ${opt.compare}`);
if (refImage && !/\.(png|jpe?g|webp)$/i.test(refImage)) fail("--compare accepts only png, jpg or webp");
if (refImage && (captureMotion || flags.has("evidence"))) fail("--compare applies to screenshots, not with --record, --frames or --evidence; e.g. --compare ref.png");
if (flags.has("dry-run")) {
  console.log(JSON.stringify({ target, ...(targets.length > 1 ? { targets: targets.map((t) => t.target) } : {}), selector, options: opt, flags: [...flags], sizes, zooms, states, groups, marks, notices, ...(stitching ? { stitch: stitchInputs } : {}) }, null, 2));
  process.exit(0);
}
// A small supervisor preserves the complete invocation and gives every run fresh state.
// The worker reports only transport/startup timeouts with 75; ordinary failures stay 1.
const attemptKey = "OIL_SHOOT_TIMEOUT_ATTEMPT";
const workerAttempt = process.env[attemptKey];
if (workerAttempt === undefined) {
  let child;
  process.on("SIGINT", () => child?.kill("SIGINT"));
  process.on("SIGTERM", () => child?.kill("SIGTERM"));
  const run = (attempt) => new Promise((ok) => {
    child = spawn(process.execPath, [...process.execArgv, process.argv[1], ...args,
      ...(attempt ? ["--timeout-scale", String(timeoutScale * 2)] : [])],
    { stdio: "inherit", env: { ...process.env, [attemptKey]: String(attempt) } });
    child.once("error", (error) => { console.error(`shoot: failed to start the screenshot process, got ${error.message}`); ok(1); });
    child.once("exit", (code, signal) => ok(signal === "SIGINT" ? 130 : signal === "SIGTERM" ? 143 : code ?? 1));
  });
  let code = await run(0);
  if (code === 75) {
    console.error(`shoot: retrying once: time limits doubled (--timeout-scale ${timeoutScale * 2}), whole run rerun with all original arguments kept`);
    code = await run(1);
  }
  process.exit(code);
}
if (typeof WebSocket !== "function") fail("Node 22 or newer is required.");
const out = resolve(opt.out);
mkdirSync(out, { recursive: true });
const temporaryFrames = new Set(), encoders = new Set();
function removeFrames() { for (const dir of temporaryFrames) rmSync(dir, { recursive: true, force: true }); temporaryFrames.clear(); }

// ---------- Local files are opened through a static server listening on localhost only, so module scripts and fetch work ----------
const MIME = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg",
  ".webp": "image/webp", ".gif": "image/gif", ".avif": "image/avif", ".woff2": "font/woff2", ".woff": "font/woff",
  ".ttf": "font/ttf", ".otf": "font/otf", ".mp4": "video/mp4", ".webm": "video/webm",
  ".txt": "text/plain; charset=utf-8", ".wasm": "application/wasm", ".glb": "model/gltf-binary",
  ".gltf": "model/gltf+json", ".bin": "application/octet-stream", ".geojson": "application/geo+json",
  ".mp3": "audio/mpeg", ".wav": "audio/wav", ".ogg": "audio/ogg", ".pdf": "application/pdf",
  ".csv": "text/csv; charset=utf-8", ".ico": "image/x-icon", ".mov": "video/quicktime", ".m4a": "audio/mp4",
  ".hdr": "application/octet-stream", ".exr": "image/x-exr", ".ktx2": "image/ktx2",
};
const privatePath = (path) => path.split(/[\\/]/).some((part) => part !== ".oil-ui" && (part.startsWith(".")
  || /^(?:credentials?|secrets?|id_(?:rsa|dsa|ecdsa|ed25519))(?:[._-]|$)/i.test(part)));
let server = null;
const localFiles = targets.filter((t) => !/^https?:\/\//i.test(t.target)).map(({ target }) => {
  const path = localPath(target);
  if (!existsSync(path)) fail(`File not found: ${target}`);
  const file = statSync(path).isDirectory() ? join(path, "index.html") : path;
  if (!existsSync(file) || !statSync(file).isFile()) fail(`File not found: ${file}`);
  return realpathSync(file);
});
let sharedRoot = localFiles.length ? dirname(localFiles[0]) : null;
for (const file of localFiles) {
  while (relative(sharedRoot, file) === ".." || relative(sharedRoot, file).startsWith(`..${sep}`) || isAbsolute(relative(sharedRoot, file))) {
    const parent = dirname(sharedRoot);
    if (parent === sharedRoot) fail("Local batch targets must be on the same drive to share a static server");
    sharedRoot = parent;
  }
}
let explicitRoot = null;
if (opt.root) {
  const candidate = resolve(opt.root);
  if (!existsSync(candidate) || !statSync(candidate).isDirectory()) fail(`--root needs an existing directory: ${opt.root}`);
  explicitRoot = realpathSync(candidate);
  if (explicitRoot === parse(explicitRoot).root || explicitRoot === realpathSync(tmpdir())) fail(`--root is too broad, use the project directory: ${opt.root}`);
  for (const file of localFiles) {
    const fromRoot = relative(explicitRoot, file);
    if (fromRoot === ".." || fromRoot.startsWith(`..${sep}`) || isAbsolute(fromRoot)) fail(`Local target is outside --root: ${file}`);
  }
}
async function resolveTarget(t) {
  if (/^https?:\/\//i.test(t)) return t;
  const { path: file, search, hash } = localAddress(t);
  if (!existsSync(file)) fail(`File not found: ${t}`);
  const isDir = statSync(file).isDirectory();
  const fileDir = realpathSync(isDir ? file : dirname(file));
  let root = explicitRoot || sharedRoot || fileDir;
  try {
    const cwdReal = realpathSync(process.cwd());
    const tmpReal = realpathSync(tmpdir());
    const relDir = relative(cwdReal, root);
    if (!explicitRoot && relDir && relDir !== ".." && !relDir.startsWith(`..${sep}`) && !isAbsolute(relDir)
      && relDir.split(sep).length <= 3 && cwdReal !== parse(cwdReal).root && cwdReal !== tmpReal && !fileDir.startsWith(tmpReal + sep)) {
      root = cwdReal;
    }
  } catch {}
  const targetFile = isDir ? join(fileDir, "index.html") : realpathSync(file);
  const pagePath = relative(root, targetFile).split(sep).map(encodeURIComponent).join("/");
  const pageURL = () => `http://127.0.0.1:${server.address().port}/${pagePath}${search}${hash}`;
  if (server) return pageURL();
  server = createServer((req, res) => {
    try {
      const origin = `http://127.0.0.1:${server.address().port}`;
      const url = new URL(req.url, origin);
      if (req.headers.host !== new URL(origin).host || url.origin !== origin || !["GET", "HEAD"].includes(req.method)) {
        res.writeHead(404).end();
        return;
      }
      const path = decodeURIComponent(url.pathname);
      if (privatePath(path)) { res.writeHead(404).end(); return; }
      const local = realpathSync(resolve(join(root, path)));
      const fromRoot = relative(root, local);
      const type = MIME[extname(local).toLowerCase()];
      if (fromRoot === ".." || fromRoot.startsWith(`..${sep}`) || isAbsolute(fromRoot) || privatePath(fromRoot) || !type || !statSync(local).isFile()) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { "Content-Type": type, "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store" });
      res.end(req.method === "HEAD" ? undefined : readFileSync(local));
    } catch {
      res.writeHead(404).end();
    }
  });
  await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
  return pageURL();
}

// ---------- Launch a separate temporary browser; never touch the user's own browser data ----------
let ws, cleaning;
let browser;
try { browser = createChrome({ timeoutMs, prefix: "oil-shoot-", label: "shoot" }); }
catch (error) { fail(error.message); }
const launchChrome = () => browser.launch();
const stopChrome = () => browser.stop(ws);
function cleanup() { return cleaning ||= (async () => { for (const child of encoders) child.kill("SIGKILL"); await stopChrome(); server?.close(); removeFrames(); })(); }
process.on("exit", () => {
  try { for (const child of encoders) child.kill("SIGKILL"); removeFrames(); } catch {}
  try { server?.close(); } catch {}
  browser.dispose();
});
process.on("SIGINT", async () => { await cleanup(); process.exit(130); });
process.on("SIGTERM", async () => { await cleanup(); process.exit(143); });
let wsUrl;
try { wsUrl = await launchChrome(); }
catch (error) {
  await cleanup();
  console.error(`shoot: browser failed to start, got ${error.message === "timeout" ? `no start within ${45 * timeoutScale} seconds` : error.message}; ${slowHint()}`);
  process.exit(error.message === "timeout" && workerAttempt === "0" ? 75 : 1);
}

// ---------- Chrome DevTools Protocol ----------
let currentContext = "connecting to the browser", transportFailure = null, finishing = false;
async function during(context, work) {
  const previous = currentContext; currentContext = context;
  try { return await work(); } finally { currentContext = previous; }
}
let sessionId, browserNeedsRestart = false;
let seq = 0;
const pending = new Map(), listeners = [];
let saveFatalReport = () => {};
function abortTransport(error) {
  if (transportFailure || finishing) return;
  transportFailure = error; process.exitCode = error.code === "TRANSPORT_TIMEOUT" && workerAttempt === "0" ? 75 : 1;
  for (const request of pending.values()) { clearTimeout(request.timer); request.no(error); }
  pending.clear();
  console.error(`shoot: ${error.message}`);
  try { saveFatalReport(error); } catch {}
  void cleanup().finally(() => process.exit(process.exitCode));
}
async function connectTransport(url) {
  ws = new WebSocket(url);
  ws.onclose = () => abortTransport(new Error(`${currentContext}: browser connection dropped unexpectedly, execution stopped; ${slowHint()}`));
  ws.onerror = () => abortTransport(new Error(`${currentContext}: browser connection error, execution stopped; ${slowHint()}`));
  await new Promise((ok, no) => {
    const timer = setTimeout(() => { const error = new Error(`Connecting to the browser: no response within ${30 * timeoutScale} seconds; ${slowHint()}`); error.code = "TRANSPORT_TIMEOUT"; no(error); abortTransport(error); }, timeoutMs(30000));
    ws.onopen = () => { clearTimeout(timer); ok(); };
    const failed = () => { clearTimeout(timer); no(transportFailure || new Error("Failed to connect to the browser")); };
    ws.addEventListener("close", failed, { once: true }); ws.addEventListener("error", failed, { once: true });
  });
  ws.onmessage = (event) => {
    const msg = JSON.parse(event.data);
    if (msg.id && pending.has(msg.id)) {
      const { ok, no, timer, context } = pending.get(msg.id);
      pending.delete(msg.id); clearTimeout(timer);
      msg.error ? no(new Error(`${context}: ${msg.error.message}`)) : ok(msg.result);
    } else if (msg.method) listeners.forEach((fn) => fn(msg));
  };
}
const send = (method, params = {}, targetSession) => new Promise((ok, no) => {
  if (transportFailure || ws.readyState !== WebSocket.OPEN) { no(transportFailure || new Error(`${currentContext}: the browser connection is already closed.`)); return; }
  const id = ++seq, context = currentContext;
  // Rasterization competes with other tasks for CPU/GPU time; allow three ordinary request budgets.
  const limit = timeoutMs(method === "Page.captureScreenshot" ? 90000 : 30000);
  const timer = setTimeout(() => {
    const error = new Error(`${context}: CDP ${method} gave no response within ${limit / 1000} seconds; ${slowHint()}`);
    error.code = "TRANSPORT_TIMEOUT";
    if (method === "Page.navigate") {
      pending.delete(id); error.code = "NAVIGATION_TIMEOUT"; no(error);
    } else if (method === "Page.captureScreenshot" && workerAttempt === "1") {
      pending.delete(id); browserNeedsRestart = true; error.code = "SCREENSHOT_TIMEOUT"; no(error);
    } else abortTransport(error);
  }, limit);
  pending.set(id, { ok, no, timer, context });
  try { ws.send(JSON.stringify({ id, method, params, ...(targetSession ? { sessionId: targetSession } : {}) })); }
  catch { abortTransport(new Error(`${context}: browser connection dropped while sending CDP ${method}, execution stopped; ${slowHint()}`)); }
});
try { await connectTransport(wsUrl); } catch { await cleanup(); process.exit(process.exitCode || 1); }

async function setupSend(...args) {
  try { return await send(...args); }
  catch (error) { if (transportFailure) { await cleanup(); process.exit(process.exitCode || 1); } throw error; }
}
const cdp = (method, params) => setupSend(method, params, sessionId);
async function setupSession() {
  const { targetId } = await setupSend("Target.createTarget", { url: "about:blank" });
  ({ sessionId } = await setupSend("Target.attachToTarget", { targetId, flatten: true }));
  await cdp("Page.enable");
  await cdp("Runtime.enable");
  await cdp("Log.enable");
  // Record WebGL contexts that failed to create or were lost: the screenshot still succeeds but the canvas is blank.
  // A page that tries webgl2 first and falls back to webgl is not a failure; only whether it finally got a context counts.
  await cdp("Page.addScriptToEvaluateOnNewDocument", { source: `(() => {
    const gl = window.__oilWebgl = { failed: [], ok: [], lost: 0 };
    const get = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...rest) {
      const ctx = get.call(this, type, ...rest);
      if (/^(webgl2?|experimental-webgl)$/.test(type)) {
        if (!ctx) gl.failed.push(this);
        else if (!gl.ok.includes(this)) { gl.ok.push(this); this.addEventListener("webglcontextlost", () => gl.lost++); }
      }
      return ctx;
    };
  })()` });
}
await setupSession();
async function restartBrowser() {
  ws.onclose = ws.onerror = ws.onmessage = null; ws.close();
  for (const request of pending.values()) { clearTimeout(request.timer); request.no(new Error("Screenshot timed out, reopening the browser")); }
  pending.clear();
  await stopChrome();
  try {
    await connectTransport(await launchChrome());
    await setupSession(); browserNeedsRestart = false;
  } catch (error) {
    abortTransport(new Error(`Browser reopen failed, got ${error.message}; ${slowHint()}`));
    throw error;
  }
}

let problems = [];
function isAutoFavicon(url) {
  try { return new URL(url || "").pathname === "/favicon.ico"; } catch { return false; }
}
listeners.push((m) => {
  if (m.sessionId !== sessionId) return;
  if (m.method === "Runtime.exceptionThrown") problems.push(`Script error: ${m.params.exceptionDetails?.exception?.description?.split("\n")[0] || m.params.exceptionDetails?.text}`);
  if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") problems.push(`Console error: ${m.params.args.map((a) => a.value ?? a.description ?? "").join(" ").slice(0, 200)}`);
  // Browsers ask for /favicon.ico on their own; a mockup without one has no page problem.
  if (m.method === "Log.entryAdded" && m.params.entry.level === "error" && !isAutoFavicon(m.params.entry.url)) problems.push(`Load error: ${m.params.entry.text.slice(0, 200)} ${m.params.entry.url || ""}`.trim());
});

const evaluate = async (expression) => {
  const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function setViewport(w, h, scale) {
  await cdp("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: scale, mobile: w < 600 });
  await cdp("Emulation.setTouchEmulationEnabled", { enabled: w < 600 });
}

async function open(url, wait = Number(opt.wait)) {
  return during(`${currentContext} / opening page ${url}`, async () => {
    let loadedListener, timer;
    const loaded = new Promise((ok) => {
      loadedListener = (m) => { if (m.sessionId === sessionId && m.method === "Page.loadEventFired") ok(); };
      listeners.push(loadedListener);
      timer = setTimeout(ok, timeoutMs(15000));
    });
    try {
      let nav, retried = false;
      try { nav = await cdp("Page.navigate", { url }); }
      catch (error) {
        if (error.code !== "NAVIGATION_TIMEOUT") throw error;
        retried = true; await sleep(300); nav = await cdp("Page.navigate", { url });
      }
      // A cancel or timeout does not mean the page cannot be opened: the browser's own navigation occasionally interrupts this one, so retry just once.
      if (!retried && nav.errorText === "net::ERR_ABORTED") { await sleep(300); nav = await cdp("Page.navigate", { url }); }
      if (nav.errorText) throw new Error(`Cannot open ${url}: ${nav.errorText}`);
      await loaded;
      await evaluate(`document.fonts ? document.fonts.ready.then(() => true) : true`);
      await sleep(wait);
    } finally {
      clearTimeout(timer); const index = listeners.indexOf(loadedListener); if (index >= 0) listeners.splice(index, 1);
    }
  });
}

async function check() {
  const found = await evaluate(`(() => {
    const out = [];
    const doc = document.documentElement;
    if (doc.scrollWidth > innerWidth + 2 && [doc, document.body].every((el) => !["hidden", "clip"].includes(getComputedStyle(el).overflowX))) {
      const examples = [];
      for (const el of document.body.querySelectorAll("*")) {
        const r = el.getBoundingClientRect(), s = getComputedStyle(el);
        if (r.width <= 0 || r.height <= 0 || r.right <= innerWidth + 2 || s.visibility !== "visible" || s.display === "none") continue;
        let alpha = 1;
        for (let node = el; node; node = node.parentElement) alpha *= parseFloat(getComputedStyle(node).opacity);
        if (alpha <= 0.05) continue;
        const cls = [...el.classList].slice(0, 2).map((name) => "." + name).join("");
        examples.push(el.tagName.toLowerCase() + (el.id ? "#" + el.id : "") + cls + " exceeds by " + Math.round((r.right - innerWidth) * 10) / 10 + "px");
        if (examples.length === 3) break;
      }
      out.push("Horizontal overflow: page is " + doc.scrollWidth + "px wide, viewport is " + innerWidth + "px" + (examples.length ? " (" + examples.join("; ") + ")" : ""));
    }
    for (const img of document.images) if (img.complete && img.naturalWidth === 0) out.push("Image failed to load: " + (img.getAttribute("src") || "").slice(0, 120));
    const gl = window.__oilWebgl;
    if (gl) {
      const blank = new Set(gl.failed.filter((c) => !gl.ok.includes(c))).size;
      if (blank) out.push("WebGL: " + blank + " canvas(es) failed to create a drawing context, the screenshot is blank");
      if (gl.lost) out.push("WebGL: drawing context lost " + gl.lost + " time(s)");
    }
    return out;
  })()`);
  return [...problems, ...found];
}

// ---------- Readability and rendering hints: contrast, too-small type, too-tight leading, stuck transparent ----------
// Runs inside the page; must not reference outer variables.
function lintPage() {
  const LABELS = {
    contrastLow: "Text contrast too low (small text under 14px and placeholders below 4.5:1, other text below 3:1, large text below 2.5:1)",
    smallText: "Text smaller than 11px", tightLeading: "Multi-line body line height too tight",
    stuck: "First-screen content stuck transparent (entrance animation not fired?)",
    inputZoom: "Input font smaller than 16px on phones (iOS zooms the page on focus)",
    dialogActions: "Dialog action buttons outside the viewport (need scrolling to reach)",
    boxedGroups: "Too much grouping by borders (many separately bordered blocks on the first screen, or bordered blocks nested in a bordered card)",
  };
  const found = new Map();
  const describe = (el) => {
    const cls = typeof el.className === "string" && el.className.trim() ? "." + el.className.trim().split(/\s+/).slice(0, 2).join(".") : "";
    const text = (el.innerText || el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 24);
    return el.tagName.toLowerCase() + (el.id ? "#" + el.id : "") + cls + (text ? ' "' + text + '"' : "");
  };
  const add = (rule, el, note) => {
    let r = found.get(rule);
    if (!r) found.set(rule, r = { rule, label: LABELS[rule], count: 0, examples: [] });
    r.count++;
    if (r.examples.length < 3) r.examples.push(describe(el) + (note ? " (" + note + ")" : ""));
  };
  const css = (el, pseudo) => getComputedStyle(el, pseudo);
  const shown = (el) => {
    const r = el.getBoundingClientRect(), s = css(el);
    return r.width > 0 && r.height > 0 && s.visibility !== "hidden" && s.display !== "none";
  };
  // Draw every color onto a canvas and read it back, so oklch, color-mix and similar notations can be compared too.
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  const colors = new Map();
  const rgba = (value) => {
    if (!ctx || !value) return { r: 0, g: 0, b: 0, a: 0 };
    if (colors.has(value)) return colors.get(value);
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = "rgba(0,0,0,0)";
    ctx.fillStyle = value;
    ctx.fillRect(0, 0, 1, 1);
    const d = ctx.getImageData(0, 0, 1, 1).data;
    const c = { r: d[0], g: d[1], b: d[2], a: d[3] / 255 };
    colors.set(value, c);
    return c;
  };
  const luminance = ({ r, g, b }) => {
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
  };
  const ratio = (a, b) => { const x = luminance(a), y = luminance(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  const over = (top, bottom) => ({
    r: top.r * top.a + bottom.r * (1 - top.a), g: top.g * top.a + bottom.g * (1 - top.a),
    b: top.b * top.a + bottom.b * (1 - top.a), a: 1,
  });
  const ownText = (el) => [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join("").trim();
  const textRect = (el) => {
    for (const node of el.childNodes) {
      if (node.nodeType !== 3 || !node.textContent.trim()) continue;
      const range = document.createRange();
      range.setStart(node, node.textContent.search(/\S/));
      range.setEnd(node, node.textContent.trimEnd().length);
      const rect = [...range.getClientRects()].find((r) => r.width > 0 && r.height > 0);
      if (rect) return rect;
    }
    return null;
  };
  const opacity = (el) => {
    let alpha = 1;
    for (let node = el; node; node = node.parentElement) alpha *= parseFloat(css(node).opacity);
    return alpha;
  };
  const scaledDown = (el) => {
    for (let node = el; node; node = node.parentElement) {
      const transform = css(node).transform;
      if (transform === "none") continue;
      const m = new DOMMatrixReadOnly(transform);
      if (Math.hypot(m.m11, m.m12, m.m13) < 0.999 || Math.hypot(m.m21, m.m22, m.m23) < 0.999) return true;
    }
    return false;
  };
  // The first Range hit by the text, not the center of a wide container. The hit stack only holds backings that actually cover the point,
  // so sibling backings are visible and the background of a narrow parent that does not exist behind absolutely positioned text is never read.
  const backdrop = (el, r) => {
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    if (hasOverlayPlate(el, r, true)) return null;
    let stack;
    if (cx >= 0 && cx < innerWidth && cy >= 0 && cy < innerHeight) {
      stack = document.elementsFromPoint(cx, cy);
      const start = stack.indexOf(el);
      if (start < 0) return null; // Do not guess the background when clipped in the viewport or not hittable.
      stack = stack.slice(start);
    } else {
      // The hit API does not cover off-screen content on long pages. First exclude points outside local scroll/clip boxes,
      // then sample only ancestors that actually cover the point, so absolutely positioned text never misreads a narrow track's background.
      stack = [];
      for (let node = el; node; node = node.parentElement) {
        const nr = node.getBoundingClientRect(), ns = css(node);
        const inX = cx >= nr.left && cx <= nr.right, inY = cy >= nr.top && cy <= nr.bottom;
        if ((["hidden", "clip", "scroll", "auto"].includes(ns.overflowX) && !inX)
          || (["hidden", "clip", "scroll", "auto"].includes(ns.overflowY) && !inY)) return null;
        if (inX && inY) stack.push(node);
      }
    }
    const layers = [];
    for (const node of stack) {
      const s = css(node);
      if (opacity(node) <= 0.05) continue;
      if (node.matches("img,video,canvas,picture,iframe,svg image") || s.backgroundImage !== "none") return null;
      const c = rgba(s.backgroundColor);
      if (c.a > 0) { layers.push(c); if (c.a >= 0.99) break; }
    }
    return layers.reverse().reduce((base, c) => over(c, base), { r: 255, g: 255, b: 255, a: 1 });
  };
  const all = [document.body, ...document.body.querySelectorAll("*")]
    .filter((el) => !el.closest("svg,script,style,noscript,template,head,[aria-hidden='true'],#oil-mark"));
  const nonTextInputs = new Set(["hidden", "checkbox", "radio", "range", "color", "file", "button", "submit", "reset", "image"]);
  const textControl = (el) => el.matches("textarea,select") || (el.tagName === "INPUT" && !nonTextInputs.has(el.type));
  const texts = all.filter((el) => (ownText(el).length >= 2 || textControl(el)) && shown(el));
  const containingRect = (node, pos) => {
    if (pos === "fixed") return { left: 0, top: 0 };
    for (let p = node; p && p.nodeType === 1; p = p.parentElement) {
      if (css(p).position !== "static") return p.getBoundingClientRect();
    }
    return document.documentElement?.getBoundingClientRect?.() || { left: 0, top: 0 };
  };
  const hasOverlayPlate = (el, r, imageOnly = false) => {
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    for (let node = el; node && node.nodeType === 1; node = node.parentElement) {
      for (const pseudo of ["::before", "::after"]) {
        const ps = css(node, pseudo);
        if (!ps || !ps.content || ps.content === "none" || !(ps.backgroundImage !== "none" || rgba(ps.backgroundColor).a > 0.05)) continue;
        if (imageOnly && ps.backgroundImage === "none") continue;
        const pw = parseFloat(ps.width), ph = parseFloat(ps.height);
        if (!(pw >= r.width * 0.5 && ph >= r.height * 0.5)) continue;
        const base = (ps.position === "absolute" || ps.position === "fixed") ? containingRect(node, ps.position) : node.getBoundingClientRect();
        const pl = base.left + (parseFloat(ps.left) || 0), pt = base.top + (parseFloat(ps.top) || 0);
        if (cx >= pl && cx <= pl + pw && cy >= pt && cy <= pt + ph) return true;
      }
      if (rgba(css(node).backgroundColor).a >= 0.99) break;
    }
    return false;
  };

  for (const el of texts) {
    const s = css(el), r = el.getBoundingClientRect();
    if (el.matches(":disabled") || el.closest("[disabled],[aria-disabled='true'],option")) continue;
    const control = textControl(el);
    if (!control && el.closest("input,textarea,select")) continue;
    const alpha = opacity(el);
    if (alpha <= 0.05) continue;
    const size = parseFloat(s.fontSize);
    if (!(size > 0)) continue; // Narrow-screen icon buttons often hide their own text with 0px on purpose.
    const sample = textRect(el) || (control ? r : null);
    if (!sample) continue; // When plain text has no visible Range, never substitute a button's icon/padding.
    if (size < 11 && !el.closest("sup,sub") && !scaledDown(el)) add("smallText", el, size + "px");
    if (control && innerWidth <= 480 && size < 16 && !scaledDown(el)) add("inputZoom", el, size + "px");
    let ink = s, hasText = true;
    if (control) {
      const value = el.tagName === "SELECT" ? [...el.selectedOptions].map((o) => o.text).join("") : el.value;
      hasText = value.length > 0;
      if (!hasText && el.placeholder?.trim() && el.matches(":placeholder-shown")) {
        ink = css(el, "::placeholder");
        hasText = true;
      }
    }
    const bg = hasText ? backdrop(el, sample) : null;
    const fg = rgba(ink.color);
    if (bg && (fg.a > 0 || control)) {
      const color = over({ ...fg, a: fg.a * alpha * (ink === s ? 1 : parseFloat(ink.opacity)) }, bg);
      const contrast = ratio(color, bg);
      const large = !control && (size >= 24 || (size >= 18.6 && parseInt(s.fontWeight, 10) >= 700));
      // Pseudo-elements are not in the hit stack; keep the backing to avoid false positives; sibling backings are already sampled in paint order, very low contrast still reports.
      if (!(contrast < 1.5 && hasOverlayPlate(el, sample))) {
        // The smaller the text, the more it leans on contrast: small text and placeholders at 4.5:1, the rest keeps 3:1.
        const floor = large ? 2.5 : (size < 14 || ink !== s) ? 4.5 : 3.0;
        if (contrast < floor) add("contrastLow", el, contrast.toFixed(2) + ":1");
      }
    }
    // Body text: paragraphs of two or more lines
    if (control) continue;
    const text = ownText(el);
    // Functional: detects CJK ideographs (U+4E00-U+9FFF) to pick the per-line character limit.
    const zh = /[\u4e00-\u9fff]/.test(text);
    if (text.length < (zh ? 30 : 60) || el.closest("code,pre,table,nav,button,label,figcaption,kbd")) continue;
    const lh = s.lineHeight === "normal" ? size * 1.2 : parseFloat(s.lineHeight);
    if (r.height < lh * 1.8) continue;
    if (lh / size < (zh ? 1.4 : 1.3)) add("tightLeading", el, (lh / size).toFixed(2));
  }

  // First-screen content stuck transparent: the screenshot misses a block when the entrance animation did not fire
  for (const el of all) {
    const r = el.getBoundingClientRect();
    if (r.top >= innerHeight || r.bottom <= 0 || r.width < 40 || r.height < 16) continue;
    if (!(ownText(el).length >= 4 || (el.tagName === "IMG" && el.complete))) continue;
    if (el.closest("[role='dialog'],[role='tooltip'],[role='menu'],[hidden],dialog:not([open]),details:not([open])")) continue;
    let alpha = 1, hider = null;
    for (let node = el; node && node.nodeType === 1; node = node.parentElement) {
      const o = parseFloat(css(node).opacity);
      if (o < 0.5 && !hider) hider = node;
      alpha *= o;
    }
    if (alpha >= 0.05 || !hider) continue;
    const hs = css(hider);
    if (/absolute|fixed/.test(hs.position) || hs.pointerEvents === "none" || css(el).visibility === "hidden") continue;
    add("stuck", el);
  }

  // Grouping by borders: text-holding blocks with visible borders on all four sides. The first screen is a stack of separately bordered cards, or one card holds several bordered sub-blocks.
  // Borders in inputs, tables, images and overlays each have their own job and do not count; absolutely positioned floating blocks do not count either.
  const BOX_STACK = 4;
  const framedInside = "table,dialog,[role='dialog'],[role='alertdialog'],[role='menu'],[role='listbox'],[role='tooltip'],[popover],#oil-mark";
  const framed = (el) => {
    const s = css(el);
    if (/absolute|fixed/.test(s.position)) return false;
    return ["Top", "Right", "Bottom", "Left"].every((side) => parseFloat(s["border" + side + "Width"]) >= 1
      && !/none|hidden/.test(s["border" + side + "Style"]) && rgba(s["border" + side + "Color"]).a >= 0.15);
  };
  const boxes = all.filter((el) => el !== document.body && !el.matches("input,select,textarea,img,video,canvas,iframe,picture,hr")
    && !el.closest(framedInside) && shown(el) && opacity(el) > 0.05 && (el.innerText || "").trim().length > 0 && framed(el));
  const sized = (el, w, h) => { const r = el.getBoundingClientRect(); return r.width >= w && r.height >= h; };
  const cards = boxes.filter((el) => sized(el, 120, 48));
  const cardSet = new Set(cards);
  const outer = cards.filter((el) => { for (let p = el.parentElement; p; p = p.parentElement) if (cardSet.has(p)) return false; return true; });
  const firstScreen = outer.filter((el) => { const r = el.getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight; });
  if (firstScreen.length >= BOX_STACK) add("boxedGroups", firstScreen[0], firstScreen.length + " separately bordered blocks on the first screen");
  const inner = new Map();
  for (const el of boxes) {
    if (!sized(el, 24, 24)) continue;
    for (let p = el.parentElement; p; p = p.parentElement) if (cardSet.has(p)) { inner.set(p, (inner.get(p) || 0) + 1); break; }
  }
  for (const [card, n] of inner) if (n >= 2) add("boxedGroups", card, n + " bordered blocks inside a bordered card");

  // Open form dialogs: the submit button and the last button must be in the viewport and not clipped by the dialog's inner scroll area.
  const reachable = (el, root) => {
    const r = el.getBoundingClientRect();
    if (r.bottom > innerHeight + 1 || r.top < -1 || r.right > innerWidth + 1 || r.left < -1) return false;
    for (let node = el.parentElement; node && node !== root.parentElement; node = node.parentElement) {
      if (!["auto", "scroll", "hidden", "clip"].includes(css(node).overflowY)) continue;
      const nr = node.getBoundingClientRect();
      if (r.bottom > nr.bottom + 1 || r.top < nr.top - 1) return false;
    }
    return true;
  };
  const missedActions = new Set();
  for (const dialog of document.querySelectorAll("dialog[open],[role='dialog'],[role='alertdialog'],[aria-modal='true']")) {
    if (dialog.closest("[hidden],[aria-hidden='true'],#oil-mark") || !shown(dialog) || opacity(dialog) <= 0.05) continue;
    const dr = dialog.getBoundingClientRect();
    if (dr.bottom <= 0 || dr.top >= innerHeight) continue;
    if (!dialog.querySelector("form,input:not([type='hidden']),textarea,select")) continue;
    const buttons = [...dialog.querySelectorAll("button,[role='button'],input[type='submit'],input[type='button']")]
      .filter((b) => shown(b) && !b.matches(":disabled") && opacity(b) > 0.05);
    if (!buttons.length) continue;
    const targets = new Set([buttons[buttons.length - 1], ...buttons.filter((b) => b.getAttribute("type") === "submit")]);
    for (const button of targets) if (!reachable(button, dialog)) missedActions.add(button);
  }
  for (const button of missedActions) add("dialogActions", button);

  return [...found.values()];
}

async function lint() {
  try {
    return await evaluate(`(${lintPage.toString()})()`);
  } catch (error) {
    return [{ rule: "lintError", label: "Readability check did not finish", count: 1, examples: [error.message.slice(0, 160)] }];
  }
}
const lintLine = (items) => items.map((i) => `${i.label} x${i.count} (${i.examples.join(", ")})`).join("; ");

async function settleAnimations(limit) {
  if (limit <= 0) return 0;
  return during(`${currentContext} / waiting for finite animations to end`, () => evaluate(`(async () => {
    const start = performance.now(), limit = ${limit};
    let waited = false;
    while (true) {
      const animations = document.getAnimations().filter((a) => (a.playState === "running" || a.pending) && a.effect
        && Number.isFinite(a.effect.getComputedTiming().endTime));
      if (!animations.length || performance.now() - start >= limit) break;
      waited = true;
      await Promise.race([Promise.all(animations.map((a) => a.finished.catch(() => {}))),
        new Promise((ok) => setTimeout(ok, Math.min(50, Math.max(0, limit - (performance.now() - start))))) ]);
    }
    return waited ? Math.min(limit, Math.round(performance.now() - start)) : 0;
  })()`));
}

async function selectorClip() {
  try {
    await locate(selector, "--selector", false, "screenshot");
    const box = await evaluate(`(async () => {
      const el = (${findSource})(${JSON.stringify(selector)})[0];
      if (!el) return null;
      const r0 = el.getBoundingClientRect();
      const hasTopBar = [...document.body.querySelectorAll("*")].slice(0, 1000).some((n) => {
        if (n === el || n.contains(el) || el.contains(n)) return false;
        const pos = getComputedStyle(n).position;
        if (pos !== "fixed" && pos !== "sticky") return false;
        const nr = n.getBoundingClientRect();
        return nr.width > innerWidth * 0.3 && nr.height > 0 && nr.height <= 160 && nr.top <= 24 && nr.bottom > 0;
      });
      if (r0.height > innerHeight * 0.65 || hasTopBar) {
        el.scrollIntoView({ block: "nearest", inline: "center", behavior: "instant" });
        const r1 = el.getBoundingClientRect();
        window.scrollTo({ top: Math.max(0, r1.top + scrollY - 72), left: scrollX, behavior: "instant" });
      } else {
        el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
      }
      await new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok)));
      const r = el.getBoundingClientRect();
      return { x: r.left + scrollX, y: r.top + scrollY, width: r.width, height: r.height };
    })()`);
    if (!box || box.width <= 0 || box.height <= 0) throw new Error(`--selector: element not found or has zero width/height: ${opt.selector}`);
    return { ...box, scale: flags.has("thumb") ? 0.5 : 1 };
  } catch (error) {
    if (transportFailure) throw error;
    await cleanup(); fail(error.message);
  }
}
// Two kinds of pages unsuited to full-page capture: content scrolls in an inner container, or a fixed shell is pinned to the viewport. Only warns, does not change behavior.
async function fullPageNote() {
  const kind = await evaluate(`(() => {
    const root = document.scrollingElement || document.documentElement;
    const tall = (el) => el.getBoundingClientRect().height >= innerHeight * 0.6;
    if (root.scrollHeight <= innerHeight + 2) {
      for (const el of document.body.querySelectorAll("*")) {
        if (/auto|scroll/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 40 && el.clientHeight >= innerHeight * 0.4) return "inner";
      }
      return "";
    }
    for (const el of document.body.querySelectorAll("*")) {
      const s = getComputedStyle(el), r = el.getBoundingClientRect();
      if (/fixed|sticky/.test(s.position) && tall(el) && r.width >= 40 && r.width < innerWidth * 0.9 && s.visibility !== "hidden" && s.display !== "none") return "shell";
    }
    return "";
  })()`);
  const note = kind === "inner" ? "--full: the page itself does not scroll, content scrolls in an inner area, so the full-page image equals the viewport image; capture evidence from the viewport image for such pages"
    : kind === "shell" ? "--full: the page has a fixed sidebar or shell pinned to the viewport, which appears only on the first screen of a full-page image; capture evidence from the viewport image for such pages" : "";
  if (note && !notices.includes(note)) notices.push(note);
  return note;
}
async function screenshot(file, full, clipOverride = null) {
  let clip = clipOverride;
  if (full) {
    const { contentSize } = await cdp("Page.getLayoutMetrics");
    clip = { x: 0, y: 0, width: Math.ceil(contentSize.width), height: Math.ceil(contentSize.height), scale: 1 };
  }
  const { data } = await cdp("Page.captureScreenshot", { format: "png", captureBeyondViewport: !!full || !!clip, ...(clip ? { clip } : {}) });
  writeFileSync(file, Buffer.from(data, "base64"));
  return file;
}

// Keep color intact: SVG icons and CSS decorations may use currentColor.
const MASK_CSS = `*,*::before,*::after{text-shadow:none!important;-webkit-text-fill-color:transparent!important;caret-color:transparent!important}
::placeholder{color:transparent!important}svg text,svg tspan{fill:transparent!important;stroke:transparent!important}`;
const mask = () => evaluate(`(() => { const s = document.createElement("style"); s.id = "oil-mask"; s.textContent = ${JSON.stringify(MASK_CSS)}; document.head.append(s); return true; })()`);

// Marked version: boxes and numbers are drawn on the topmost layer, positioned in document coordinates so they line up in full-page shots too.
async function mark() {
  for (const { selector } of marks) await locate(selector, "--mark", false);
  const result = await evaluate(`((selectors) => {
    const find = ${findSource};
    const layer = document.createElement("div");
    layer.id = "oil-mark";
    layer.style.cssText = "position:absolute;left:0;top:0;width:0;height:0;z-index:2147483647;pointer-events:none";
    const color = "#e8175d";
    const missing = [];
    selectors.forEach(({ label, selector }) => {
      let found;
      try { found = find(selector); } catch { missing.push(selector + " (invalid selector)"); return; }
      const boxes = found.map((el) => el.getBoundingClientRect()).filter((r) => r.width > 0 && r.height > 0);
      if (!boxes.length) { missing.push(selector + (found.length ? " (element not visible)" : "")); return; }
      boxes.forEach((r, j) => {
        const box = document.createElement("div");
        box.style.cssText = "position:absolute;box-sizing:border-box;border:2px solid " + color + ";border-radius:3px;" +
          "left:" + (r.left + scrollX - 4) + "px;top:" + (r.top + scrollY - 4) + "px;width:" + (r.width + 8) + "px;height:" + (r.height + 8) + "px";
        if (j === 0) {
          // Put the number of a small element outside its box so it does not cover the element; use the right side if the left does not fit.
          const small = r.width < 48 || r.height < 28;
          const pos = !small ? "left:-12px;top:-12px" : r.left + scrollX - 34 >= 0 ? "left:-30px;top:" + (r.height / 2 - 7) + "px" : "right:-30px;top:" + (r.height / 2 - 7) + "px";
          const tag = document.createElement("span");
          tag.textContent = label;
          tag.style.cssText = "position:absolute;" + pos + ";min-width:22px;height:22px;padding:0 6px;box-sizing:border-box;border-radius:11px;" +
            "background:" + color + ";color:#fff;font:600 13px/22px -apple-system,'PingFang SC',sans-serif;text-align:center;box-shadow:0 0 0 2px #fff";
          box.append(tag);
        }
        layer.append(box);
      });
    });
    document.body.append(layer);
    return missing;
  })(${JSON.stringify(marks)})`);
  if (result.length) throw new Error(`--mark: element not found: ${result.join("; ")}`);
}
const unmark = () => evaluate(`(document.getElementById("oil-mark")?.remove(), true)`);

// ---------- Actions ----------
// Serialized into the page; each helper includes its own dependencies.
function hiddenReason(el) {
  const describe = (e) => e.tagName.toLowerCase() + (e.id ? "#" + e.id : "");
  for (let e = el; e; e = e.parentElement) {
    const style = getComputedStyle(e);
    const owner = e === el ? "" : "hidden by ancestor " + describe(e) + ": ";
    if (style.display === "none") return owner + "display:none";
    // An ancestor's hidden visibility can be overridden by the child.
    if (e === el && (style.visibility === "hidden" || style.visibility === "collapse")) {
      let owner = e;
      while (owner.parentElement && getComputedStyle(owner.parentElement).visibility === style.visibility) owner = owner.parentElement;
      return (owner === el ? "" : "hidden by ancestor " + describe(owner) + ": ") + "visibility:" + style.visibility;
    }
    if (Number(style.opacity) === 0) return owner + "opacity:0";
    if (style.contentVisibility === "hidden") return owner + "content-visibility:hidden";
    if (e !== el && e.tagName === "DETAILS" && !e.open && !e.querySelector(":scope > summary")?.contains(el)) return "hidden by ancestor " + describe(e) + ": details not expanded";
  }
  const r = el.getBoundingClientRect();
  if (!r.width || !r.height) return "size is 0 (width " + r.width + "px, height " + r.height + "px)";
  if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return "hidden by an ancestor or the browser layout";
  return null;
}
// Normalize at lookup time so existing --dry-run selector objects remain byte-for-byte stable.
// Read quoted strings/brackets before recognizing Playwright operators: their literals are CSS data.
function compatibleSelector(selector) {
  if (selector.kind === "text") return selector;
  const source = selector.kind === "has-text" ? selector.css : selector.value;
  const received = selector.kind === "has-text" ? `${selector.css}:has-text(${JSON.stringify(selector.value)})` : source;
  const filters = [], legacyText = selector.kind === "has-text" ? selector.value : null;
  let css = "", nth, depth = 0;
  const unsupported = () => {
    const value = filters[0]?.value ?? legacyText ?? "Send money";
    const error = new Error(`Cannot convert selector, got ${received}; use text matching or CSS, indexes start at 0`);
    error.selectorExample = filters.length || legacyText !== null ? `text=${JSON.stringify(value)}` : `${!depth && css.trim() || ".item"} >> nth=1`;
    throw error;
  };
  const quotedEnd = (start) => {
    for (let i = start + 1; i < source.length; i++) {
      if (source[i] === "\\") { i++; continue; }
      if (source[i] === source[start]) return i;
    }
    unsupported();
  };
  for (let i = 0; i < source.length;) {
    const c = source[i];
    if (c === "\\") { css += source.slice(i, i + 2); i += 2; continue; }
    if (c === '"' || c === "'") { const end = quotedEnd(i); css += source.slice(i, end + 1); i = end + 1; continue; }
    if (c === "[") {
      let end = i + 1;
      for (; end < source.length && source[end] !== "]"; end++) {
        if (source[end] === "\\") end++;
        else if (source[end] === '"' || source[end] === "'") end = quotedEnd(end);
      }
      const attr = source.slice(i, end + 1);
      css += attr.replace(/^(\[\s*[^\s~|^$*!=\]]+\s*[~|^$*]?=\s*)(\d[^\s"'\\\[\]]*)(\s*(?:[is]\s*)?\])$/, (_, prefix, value, suffix) => prefix + JSON.stringify(value) + suffix);
      i = end + 1; continue;
    }
    if (source.startsWith(">>", i)) {
      if (depth || legacyText !== null) unsupported();
      const match = source.slice(i).match(/^>>\s*nth\s*=\s*(-?\d+)\s*$/);
      if (!match || !Number.isSafeInteger(Number(match[1]))) unsupported();
      nth = Number(match[1]); break;
    }
    const pseudo = source.slice(i).match(/^:(has-text|text-is)\(/);
    if (pseudo) {
      let end = i + pseudo[0].length, start = end;
      for (; end < source.length && source[end] !== ")"; end++) {
        if (source[end] === "\\") end++;
        else if (source[end] === '"' || source[end] === "'") end = quotedEnd(end);
        else if (source[end] === "(") unsupported();
      }
      if (end >= source.length) unsupported();
      const argument = source.slice(start, end).trim();
      const quoted = /^("|')[\s\S]*\1$/.test(argument);
      if (!quoted && /["']/.test(argument)) unsupported();
      const value = quoted ? argument.slice(1, -1).replace(/\\(["'\\])/g, "$1") : argument;
      filters.push({ exact: pseudo[1] === "text-is", value });
      if (depth) unsupported();
      i = end + 1; continue;
    }
    // A descendant/combinator after a text filter changes the subject; do not silently drop it.
    if (filters.length && depth === 0 && /[\s>+~,]/.test(c) && source.slice(i).trim() && !source.slice(i).trimStart().startsWith(">>")) unsupported();
    if (c === "(") depth++;
    if (c === ")") depth--;
    css += c; i++;
  }
  if (legacyText !== null) filters.push({ exact: false, value: legacyText });
  if (!filters.length) return { kind: "css", value: css.trim(), ...(nth === undefined ? {} : { nth }) };
  return { kind: "filtered-text", css: css.trim() || "*", value: filters[0].value, filters, ...(nth === undefined ? {} : { nth }) };
}
function findElements(selector, includeHidden = false) {
  selector = compatibleSelector(selector);
  const reason = hiddenReason;
  const text = (el) => (includeHidden && reason(el) ? el.textContent : typeof el.innerText === "string" ? el.innerText : el.textContent || "").trim().replace(/\s+/g, " ");
  let all = [...document.querySelectorAll(selector.kind === "css" ? selector.value : selector.css || "*")];
  if (selector.kind === "filtered-text") {
    all = all.filter((el) => !el.closest("script,style,template,noscript,head") && selector.filters.every((f) => {
      const wanted = f.value.trim().replace(/\s+/g, " ");
      return f.exact ? text(el) === wanted : text(el).includes(wanted);
    }));
    // Unscoped text lookup uses the existing deepest-text-first behavior instead of clicking body.
    if (selector.css === "*") all.sort((a, b) => {
      const depth = (el) => { let n = 0; for (; el; el = el.parentElement) n++; return n; };
      return depth(b) - depth(a);
    });
  }
  if (selector.nth !== undefined) {
    const index = selector.nth < 0 ? all.length + selector.nth : selector.nth;
    all = index >= 0 && index < all.length ? [all[index]] : [];
  }
  const visible = all.filter((el) => !reason(el));
  if (selector.kind === "css" || selector.kind === "filtered-text") return includeHidden ? all : visible;
  const wanted = selector.value.trim().replace(/\s+/g, " ");
  const match = (pool) => {
    // Script literals and metadata are not page text, including in hidden-match diagnostics.
    pool = pool.filter((el) => !el.closest("script,style,template,noscript,head"));
    let found = pool.filter((el) => text(el) === wanted);
    if (!found.length) found = pool.filter((el) => text(el).includes(wanted));
    const depth = (el) => { let n = 0; for (; el; el = el.parentElement) n++; return n; };
    found.sort((a, b) => depth(b) - depth(a) || Number(b.matches("button,a,[role=button],input,label,summary,[tabindex]")) - Number(a.matches("button,a,[role=button],input,label,summary,[tabindex]")));
    return found;
  };
  return includeHidden ? match(all) : match(visible).slice(0, 1);
}
const findSource = findElements.toString().replace("selector = compatibleSelector(selector);", "selector = (" + compatibleSelector.toString() + ")(selector);")
  .replace("const reason = hiddenReason;", "const reason = " + hiddenReason.toString() + ";");
async function locate(selector, context, scroll = true, action = "click", params = {}) {
  const result = await evaluate(String.raw`((selector) => {
    const find = ${findSource}, reason = ${hiddenReason.toString()};
    let found, usable;
    try { found = find(selector, true); usable = find(selector); } catch (error) { return { invalid: true, detail: error.message, selectorExample: error.selectorExample }; }
    const el = usable[0];
    if (el) {
      let r = el.getBoundingClientRect();
      if (${scroll} && (r.bottom <= 0 || r.right <= 0 || r.top >= innerHeight || r.left >= innerWidth)) {
        el.scrollIntoView({ block: "center", inline: "center" }); r = el.getBoundingClientRect();
      }
      const x = Math.max(1, Math.min(innerWidth - 1, r.left + r.width / 2)), y = Math.max(1, Math.min(innerHeight - 1, r.top + r.height / 2));
      const warnings = [];
      if (${scroll && ["click", "dblclick", "hover"].includes(action)}) {
        const identify = (element) => {
          const parts = [];
          for (let e = element; e; e = e.parentElement) {
            let part = e.localName;
            if (e.id) part += "#" + CSS.escape(e.id);
            else {
              part += [...e.classList].slice(0, 3).map((c) => "." + CSS.escape(c)).join("");
              const siblings = e.parentElement ? [...e.parentElement.children].filter((s) => s.localName === e.localName) : [e];
              if (siblings.length > 1) part += ":nth-of-type(" + (siblings.indexOf(e) + 1) + ")";
            }
            parts.unshift(part);
            if (document.querySelectorAll(parts.join(" > ")).length === 1) break;
          }
          return parts.join(" > ");
        };
        const top = document.elementFromPoint(x, y);
        if (top && top !== el && !el.contains(top)) warnings.push("center point is covered by " + identify(top) + ", the action still runs");
        const disabled = [];
        if (el.hasAttribute("disabled") || el.matches(":disabled")) disabled.push("disabled");
        if (el.getAttribute("aria-disabled")?.toLowerCase() === "true") disabled.push('aria-disabled="true"');
        if (getComputedStyle(el).pointerEvents === "none") disabled.push("pointer-events: none");
        if (disabled.length) warnings.push("target is disabled (" + disabled.join(", ") + "), the action still runs");
      }
      return { x, y, warnings };
    }
    const hints = [], suggestions = [];
    const css = selector.kind === "css" ? selector.value : selector.css || "";
    const attrs = [...css.matchAll(/\[([^\s~|^$*!=\]]+)(?:[^\]]*)\]/g)].map((m) => m[1]);
    for (const attr of selector.kind === "css" ? [...new Set(attrs)] : []) {
      const candidates = [...document.querySelectorAll("*")].filter((e) => e.hasAttribute(attr));
      candidates.sort((a, b) => Number(!!reason(a)) - Number(!!reason(b)));
      const seen = new Set();
      for (const e of candidates) {
        const value = e.getAttribute(attr); if (seen.has(value)) continue; seen.add(value);
        const query = "[" + CSS.escape(attr) + "=" + JSON.stringify(value) + "]";
        if (hints.length < 5) hints.push(attr + "=" + JSON.stringify(value) + (reason(e) ? " (not visible)" : ""));
        if (!reason(e)) suggestions.push(query);
      }
      if (!candidates.length && hints.length < 5) hints.push("the page has no attribute " + attr);
    }
    if (selector.kind !== "css") {
      const distance = ${distance.toString()};
      const texts = [...new Set([...document.querySelectorAll("body *")].filter((e) => !reason(e))
        .map((e) => (typeof e.innerText === "string" ? e.innerText : e.textContent || "").trim().replace(/\s+/g, " ")).filter((t) => t && t.length < 160))];
      const wanted = selector.value.trim().replace(/\s+/g, " ");
      const contains = (t) => t.includes(wanted) || wanted.includes(t);
      texts.sort((a, b) => Number(contains(b)) - Number(contains(a)) || distance(a, wanted) - distance(b, wanted));
      hints.push(...texts.slice(0, 5).map((t) => "visible text " + JSON.stringify(t)));
      suggestions.push(...texts.slice(0, 5).map((t) => "text=" + JSON.stringify(t)));
    }
    if (!hints.length) {
      const prefix = css.replace(/\s*[^\s]+$/, "").replace(/[>+~]\s*$/, "").trim();
      let matches = []; try { if (prefix) matches = [...document.querySelectorAll(prefix)]; } catch {}
      hints.push("after dropping the last part, " + JSON.stringify(prefix || "(empty)") + " matches " + matches.length + " element(s)");
      if (matches.some((e) => !reason(e))) suggestions.push(prefix);
    }
    const closed = found[0]?.closest("details:not([open])"), summary = closed?.querySelector(":scope > summary");
    const opener = summary && !reason(summary) ? (closed.id ? "#" + CSS.escape(closed.id) + " > summary" : "details:not([open]) > summary") : null;
    let iframes = 0, shadowRoots = 0;
    if (!found.length) {
      const roots = [document];
      for (let i = 0; i < roots.length; i++) for (const e of roots[i].querySelectorAll("*")) {
        if (e.localName === "iframe") iframes++;
        if (e.shadowRoot) { shadowRoots++; roots.push(e.shadowRoot); }
      }
    }
    return { opener, missing: !found.length, count: found.length, reasons: [...new Set(found.map(reason))].slice(0, 5), hints: hints.slice(0, 5), suggestion: suggestions[0], iframes, shadowRoots };
  })(${JSON.stringify(selector)})`);
  const source = selector.kind === "css" ? selector.value : selector.kind === "text" ? `text=${selector.value}` : `${selector.css}:has-text(${JSON.stringify(selector.value)})`;
  const suffix = action === "drag" ? ` ${params.dx ?? 0} ${params.dy ?? 0}` : ["type", "fill"].includes(action) ? ` ${JSON.stringify(params.text ?? "text")}` : action === "select" ? ` ${JSON.stringify(params.value ?? "option")}` : "";
  const example = result.opener && !result.suggestion ? `click ${result.opener}` : `${action} ${result.suggestion || (selector.kind === "css" ? ".open" : 'text="Send money"')}${suffix}`;
  if (result.invalid && result.detail?.startsWith("Cannot convert selector")) {
    const selectorExample = ["type", "fill", "select"].includes(action) ? JSON.stringify(result.selectorExample) : result.selectorExample;
    const rewrite = context === "--mark" ? `--mark ${quoteArg(`1=${result.selectorExample}`)}` : `${action} ${selectorExample}${suffix}`;
    throw new Error(`${context}: ${result.detail}; e.g. ${rewrite}`);
  }
  if (result.invalid) throw new Error(`${context}: got ${source}, which is not valid CSS; text forms text="Send money" and button:has-text("Undo") are supported, e.g. ${action} text="Send money"${suffix}`);
  const scope = result.iframes || result.shadowRoots ? `; selectors search the main document only, the page has ${result.iframes} iframe(s) and ${result.shadowRoots} open shadow root(s)` : "";
  if (result.missing) throw new Error(`${context}: element not found ${source}; clues: ${result.hints.join("; ")}; e.g. ${example}${scope}`);
  if (result.count) throw new Error(`${context}: matched ${result.count} element(s) ${source}, but none is visible so it cannot be operated (${result.reasons.join("; ")}); run the step that makes it appear first, or switch to a currently visible element; clues: ${result.hints.join("; ")}; e.g. ${example}`);
  for (const warning of result.warnings || []) {
    const message = `${context}: ${warning}`;
    problems.push(message); console.log(`Hint: ${message}`);
  }
  return result;
}
const KEYS = { ArrowUp: 38, ArrowDown: 40, ArrowLeft: 37, ArrowRight: 39, Enter: 13, Escape: 27, Tab: 9, " ": 32, Space: 32, Home: 36, End: 35, PageUp: 33, PageDown: 34, Backspace: 8, Delete: 46 };
const mouse = (type, x, y, extra = {}) => cdp("Input.dispatchMouseEvent", { type, x, y, button: "left", pointerType: "mouse", ...extra });
async function runSteps(steps = [], observer = {}) {
  for (const [i, step] of steps.entries()) {
    const { action, selector, params } = step;
    const context = `Step ${i + 1} "${step.raw}"`;
    await during(`${currentContext} / ${context}`, async () => {
      await observer.step?.(step, i);
      if (action === "wait") { await sleep(params.ms); return; }
      if (action === "waitfor") {
        const end = Date.now() + timeoutMs(5000);
        while (true) {
          try { await locate(selector, context, false, action, params); break; }
          catch (error) { if ((!error.message.includes("element not found") && !error.message.includes("none is visible")) || Date.now() >= end) throw error; await sleep(100); }
        }
        return;
      }
      if (["click", "hover", "dblclick", "drag"].includes(action)) {
        const p = await locate(selector, context, true, action, params);
        await mouse("mouseMoved", p.x, p.y);
        if (action === "hover") { await sleep(200); return; }
        await observer.before?.(step, i);
        await mouse("mousePressed", p.x, p.y, { clickCount: 1, buttons: 1 });
        if (action === "drag") {
          for (let n = 1; n <= 24; n++) { await mouse("mouseMoved", p.x + params.dx * n / 24, p.y + params.dy * n / 24, { buttons: 1 }); await sleep(16); }
          await mouse("mouseReleased", p.x + params.dx, p.y + params.dy, { clickCount: 1 });
        } else {
          await mouse("mouseReleased", p.x, p.y, { clickCount: 1 });
          if (action === "dblclick") {
            await mouse("mousePressed", p.x, p.y, { clickCount: 2 }); await mouse("mouseReleased", p.x, p.y, { clickCount: 2 });
          }
        }
        await observer.after?.(step, i);
        await sleep(120);
      } else if (["type", "fill", "select"].includes(action)) {
        await locate(selector, context, false, action, params);
        await observer.before?.(step, i);
        await evaluate(`(() => {
          const el = (${findSource})(${JSON.stringify(selector)})[0];
          el.focus();
          ${action === "select" ? `if (!(el instanceof HTMLSelectElement)) throw new Error(${JSON.stringify(`${context}: select needs a native dropdown; e.g. select #country China`)});
          const option = [...el.options].find((o) => o.value === ${JSON.stringify(params.value)}) || [...el.options].find((o) => o.textContent.trim() === ${JSON.stringify(params.value)});
          if (!option) throw new Error(${JSON.stringify(`${context}: dropdown option not found ${params.value}; e.g. select #country China`)});
          el.value = option.value; el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true }));` : action === "fill" ? `
          if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
            const prototype = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
            const set = Object.getOwnPropertyDescriptor(prototype, "value").set;
            set.call(el, ""); set.call(el, ${JSON.stringify(params.text)});
          } else if (el.isContentEditable) {
            el.replaceChildren(); el.textContent = ${JSON.stringify(params.text)};
            const range = document.createRange(); range.selectNodeContents(el); range.collapse(false);
            const selection = getSelection(); selection.removeAllRanges(); selection.addRange(range);
          } else throw new Error(${JSON.stringify(`${context}: fill needs an input, textarea or editable element; e.g. fill #message "hello world"`)});
          el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));` : ""}
          return true;
        })()`);
        if (action === "type") await cdp("Input.insertText", { text: params.text });
        await observer.after?.(step, i);
        await sleep(120);
      } else if (action === "key") {
        const modifiers = params.modifiers.reduce((n, k) => n | ({ Alt: 1, Control: 2, Meta: 4, Shift: 8, ControlOrMeta: process.platform === "darwin" ? 4 : 2 })[k], 0);
        const key = params.key === "Space" ? " " : params.key;
        const code = KEYS[params.key] ?? key.toUpperCase().charCodeAt(0);
        const event = { key, code: /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : /^\d$/.test(key) ? `Digit${key}` : params.key, windowsVirtualKeyCode: code, modifiers };
        await observer.before?.(step, i);
        await cdp("Input.dispatchKeyEvent", { type: "keyDown", ...event, ...(modifiers & 4 && key.toLowerCase() === "a" ? { commands: ["selectAll"] } : {}) });
        await cdp("Input.dispatchKeyEvent", { type: "keyUp", ...event });
        await observer.after?.(step, i); await sleep(80);
      } else if (action === "scroll") { await evaluate(`scrollBy(0, ${params.dy}), true`); await sleep(200); }
    });
  }
}

// ---------- Local stitching and screen-recording sequences: share one proportional layout ----------
async function composeImages(items, file, columns, crop = null) {
  const example = stitching ? '--stitch before.png --stitch after.png --columns 2 --out shots' : 'page.html --record --frames 8 --columns 4 --out shots';
  const types = { ".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp", ".gif": "image/gif", ".avif": "image/avif", ".bmp": "image/bmp", ".svg": "image/svg+xml" };
  const inputs = items.map((item, i) => {
    try { return { ...item, data: `data:${types[extname(item.path).toLowerCase()] || "application/octet-stream"};base64,${readFileSync(item.path).toString("base64")}` }; }
    catch (error) { throw new Error(`Failed to read stitch image ${i + 1}, got ${item.path} (${error.code || error.message}); e.g. --stitch before.png --label "before" --out shots`); }
  });
  // Render off the recorded page so its scripts, styles and fonts cannot alter the composition.
  await open("data:text/html,<meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\">", 0);
  const result = await evaluate(`(async (items, columns, crop) => {
    const images = await Promise.all(items.map((item, i) => new Promise((ok, no) => {
      const image = new Image(); image.onload = () => ok(image);
      image.onerror = () => no(new Error('Cannot decode stitch image ' + (i + 1) + ', got ' + item.path + '; e.g. --stitch before.png --label "before" --out shots'));
      image.src = item.data;
    })));
    const margin = 24, gap = 16, lineHeight = 24;
    const normalized = !!crop || items.some((item) => item.matchWidth !== undefined || item.scale !== undefined);
    const regions = images.map((image, i) => {
      const scale = items[i].matchWidth !== undefined ? items[0].matchWidth / items[i].matchWidth : (items[i].scale ?? 1);
      const width = image.naturalWidth * scale, height = image.naturalHeight * scale;
      if (![scale, width, height].every((n) => Number.isFinite(n) && n > 0)) throw new Error('Stitch image ' + (i + 1) + ' scale is too large or too small, got ' + scale + '; e.g. ' + ${JSON.stringify(SCALE_EXAMPLE)});
      if (items[i].matchWidth > image.naturalWidth) throw new Error('Stitch image ' + (i + 1) + ' shared element width exceeds the original width, got ' + items[i].matchWidth + ', original width ' + image.naturalWidth + '; e.g. ' + ${JSON.stringify(STITCH_EXAMPLE)});
      if (crop && (crop.x + crop.width > width + 1e-7 || crop.y + crop.height > height + 1e-7)) throw new Error('Stitch image ' + (i + 1) + ' crop exceeds the image, got ' + JSON.stringify(crop) + ', after scaling it is ' + width + '×' + height + '; shrink the crop or drop --crop to see the whole image first, e.g. ' + ${JSON.stringify(SCALE_EXAMPLE)});
      const region = crop || { x: 0, y: 0, width, height };
      return { scale, width: region.width, height: region.height,
        sourceCrop: { x: region.x / scale, y: region.y / scale, width: region.width / scale, height: region.height / scale } };
    });
    const widest = Math.max(...regions.map((region) => region.width));
    const cell = Math.ceil(Math.min(640, Math.max(items.some((item) => item.label) ? 160 : 1, widest)));
    // A single preview factor preserves the declared relationship, even for different image widths.
    const commonFit = Math.min(1, cell / widest);
    columns = Math.min(columns, images.length);
    const canvas = document.createElement('canvas'), ctx = canvas.getContext('2d');
    const font = '18px "PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif';
    ctx.font = font;
    const labels = items.map((item) => {
      if (!item.label) return [];
      return String(item.label).split(/\\r?\\n/).flatMap((paragraph) => {
        const lines = []; let line = '';
        for (const character of paragraph) {
          if (line && ctx.measureText(line + character).width > cell) { lines.push(line); line = ''; }
          line += character;
        }
        lines.push(line); return lines;
      });
    });
    const dimensions = images.map((image, i) => {
      const region = regions[i], fit = normalized ? commonFit : Math.min(1, cell / region.width);
      return { naturalWidth: image.naturalWidth, naturalHeight: image.naturalHeight,
        scale: region.scale, renderScale: region.scale * fit, sourceCrop: region.sourceCrop,
        ...(items[i].matchWidth !== undefined ? { matchWidth: items[i].matchWidth } : {}),
        width: Math.max(1, Math.round(region.width * fit)), height: Math.max(1, Math.round(region.height * fit)),
        labelHeight: labels[i].length ? 8 + labels[i].length * lineHeight : 0 };
    });
    const heights = [];
    dimensions.forEach((item, i) => { const row = Math.floor(i / columns); heights[row] = Math.max(heights[row] || 0, item.height + item.labelHeight); });
    canvas.width = columns * cell + (columns - 1) * gap + margin * 2;
    canvas.height = heights.reduce((sum, height) => sum + height, 0) + (heights.length - 1) * gap + margin * 2;
    if (canvas.width > 32767 || canvas.height > 32767 || canvas.width * canvas.height > 67108864) throw new Error('Stitch canvas too large, got ' + canvas.width + '×' + canvas.height + '; reduce the images/frames or adjust the columns, e.g. ' + ${JSON.stringify(example)});
    ctx.fillStyle = '#ececea'; ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.font = font; ctx.textBaseline = 'top';
    let top = margin;
    const layout = dimensions.map((item, i) => {
      const row = Math.floor(i / columns), column = i % columns;
      if (i && !column) top += heights[row - 1] + gap;
      const x = margin + column * (cell + gap) + Math.floor((cell - item.width) / 2);
      const source = item.sourceCrop;
      ctx.drawImage(images[i], source.x, source.y, source.width, source.height, x, top, item.width, item.height);
      ctx.fillStyle = '#333';
      labels[i].forEach((line, index) => ctx.fillText(line, margin + column * (cell + gap), top + item.height + 8 + index * lineHeight));
      return { ...item, x, y: top, label: items[i].label || '', labelY: top + item.height + 8 };
    });
    const data = canvas.toDataURL('image/png').split(',')[1];
    if (!data) throw new Error('Cannot export the stitch as PNG; reduce the images/frames, e.g. ' + ${JSON.stringify(example)});
    return { data, width: canvas.width, height: canvas.height, columns, ...(crop ? { crop } : {}), items: layout };
  })(${JSON.stringify(inputs)}, ${columns}, ${JSON.stringify(crop)})`);
  writeFileSync(file, Buffer.from(result.data, "base64"));
  const { data, ...layout } = result;
  return { file: basename(file), ...layout };
}

// ---------- Side-by-side sheet: lay the screenshots out as one image in the same browser ----------
async function sheet(items, file, w, h) {
  const cell = Math.min(w, 420);
  const escapeHtml = (text) => String(text).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  const figures = items.map(({ path, label }) =>
    `<figure><img src="data:image/png;base64,${readFileSync(path).toString("base64")}"><figcaption>${escapeHtml(label)}</figcaption></figure>`).join("");
  const html = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><style>body{margin:0;padding:32px;background:#ececea;font:13px -apple-system,"PingFang SC",sans-serif;color:#555}
main{display:flex;gap:24px;align-items:flex-start}figure{margin:0;width:${cell}px}img{width:100%;display:block;border-radius:12px;box-shadow:0 1px 3px #0002}
figcaption{margin-top:10px}</style><main>${figures}</main>`;
  const tmp = browser.tempFile("sheet.html");
  writeFileSync(tmp, html);
  const width = items.length * cell + (items.length - 1) * 24 + 64;
  await setViewport(width, Math.round((cell * h) / w) + 120, 1);
  await open(`file://${tmp}`);
  return screenshot(file, true);
}

// ---------- Comparison page: for restoration, put the screenshot next to the reference, overlay them and produce a difference heat map ----------
const IMAGE_TYPES = { ".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp" };
const CELLS = ["top-left", "top-center", "top-right", "middle-left", "center", "middle-right", "bottom-left", "bottom-center", "bottom-right"];
async function compare(buildPath, refPath, file) {
  const ref = `data:${IMAGE_TYPES[extname(refPath).toLowerCase()]};base64,${readFileSync(refPath).toString("base64")}`;
  const build = `data:image/png;base64,${readFileSync(buildPath).toString("base64")}`;
  const html = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<style>body{margin:0;padding:28px;background:#ececea;font:13px -apple-system,"PingFang SC",sans-serif;color:#555}
main{display:grid;grid-template-columns:repeat(2,720px);gap:24px 20px;align-items:start}figure{margin:0}
canvas{width:100%;display:block;border-radius:8px;box-shadow:0 1px 3px #0002;background:#fff}figcaption{margin-top:8px}</style>
<main><figure><canvas id="ref"></canvas><figcaption>Reference</figcaption></figure><figure><canvas id="build"></canvas><figcaption>Current</figcaption></figure>
<figure><canvas id="overlay"></canvas><figcaption>Overlay (current at 50% over the reference)</figcaption></figure><figure><canvas id="diff"></canvas><figcaption id="note">Difference</figcaption></figure></main>
<script>(async () => {
  const load = (src) => new Promise((ok, no) => { const i = new Image(); i.onload = () => ok(i); i.onerror = () => no(new Error("Cannot open the reference image")); i.src = src; });
  const [ref, build] = await Promise.all([load(${JSON.stringify(ref)}), load(${JSON.stringify(build)})]);
  const W = build.naturalWidth, refH = Math.round(ref.naturalHeight * W / ref.naturalWidth), H = Math.min(refH, build.naturalHeight);
  const paint = (id, fn) => { const c = document.getElementById(id); c.width = W; c.height = H; const x = c.getContext("2d"); fn(x); return x; };
  paint("ref", (x) => x.drawImage(ref, 0, 0, W, refH));
  paint("build", (x) => x.drawImage(build, 0, 0));
  paint("overlay", (x) => { x.drawImage(ref, 0, 0, W, refH); x.globalAlpha = 0.5; x.drawImage(build, 0, 0); });
  // Scale to 480 wide and compare colors pixel by pixel: a difference over 0.1 in any channel counts as "different"; antialiasing and one- or two-pixel offsets are ignored
  const sw = 480, sh = Math.max(1, Math.round(H * sw / W));
  const sample = (img) => { const c = document.createElement("canvas"); c.width = sw; c.height = sh; const x = c.getContext("2d", { willReadFrequently: true });
    const k = img.naturalWidth / W; x.drawImage(img, 0, 0, img.naturalWidth, H * k, 0, 0, sw, sh); return x.getImageData(0, 0, sw, sh).data; };
  const a = sample(ref), b = sample(build);
  const lum = (d, i) => (0.2126 * d[i] + 0.7152 * d[i + 1] + 0.0722 * d[i + 2]) / 255;
  const heat = new ImageData(sw, sh), sums = Array(9).fill(0), counts = Array(9).fill(0);
  let total = 0;
  for (let y = 0; y < sh; y++) for (let x = 0; x < sw; x++) {
    const i = (y * sw + x) * 4, d = Math.max(Math.abs(a[i] - b[i]), Math.abs(a[i + 1] - b[i + 1]), Math.abs(a[i + 2] - b[i + 2])) / 255, cell = Math.min(2, Math.floor(y * 3 / sh)) * 3 + Math.min(2, Math.floor(x * 3 / sw));
    const hit = d > 0.1 ? 1 : 0;
    total += hit; sums[cell] += hit; counts[cell]++;
    const g = lum(b, i) * 255 * 0.35 + 150;
    heat.data[i] = hit ? 225 : g; heat.data[i + 1] = hit ? 40 : g; heat.data[i + 2] = hit ? 60 : g; heat.data[i + 3] = 255;
  }
  const small = document.createElement("canvas"); small.width = sw; small.height = sh; small.getContext("2d").putImageData(heat, 0, 0);
  const cells = sums.map((s, i) => +(100 * s / Math.max(1, counts[i])).toFixed(1));
  paint("diff", (x) => {
    x.drawImage(small, 0, 0, W, H);
    x.strokeStyle = "#0006"; x.lineWidth = Math.max(1, W / 420); x.fillStyle = "#111"; x.font = "600 " + Math.round(W / 22) + "px -apple-system,sans-serif";
    for (let i = 0; i < 9; i++) { const cx = (i % 3) * W / 3, cy = Math.floor(i / 3) * H / 3; x.strokeRect(cx, cy, W / 3, H / 3); x.fillText(cells[i] + "%", cx + W / 60, cy + W / 18); }
  });
  window.__compare = { overall: +(100 * total / (sw * sh)).toFixed(1), cells, refHeight: refH, buildHeight: build.naturalHeight };
})().catch((e) => { window.__compare = { error: e.message }; });</script>`;
  const tmp = browser.tempFile("compare.html");
  writeFileSync(tmp, html);
  await setViewport(2 * 720 + 20 + 56, 900, 1);
  await open(`file://${tmp}`);
  let result = null;
  for (let i = 0; i < 50 && !result; i++) { result = await evaluate(`window.__compare || null`); if (!result) await sleep(100); }
  if (!result || result.error) throw new Error(`Comparison page was not produced: ${result?.error || "timeout"}`);
  await screenshot(file, true);
  const worst = result.cells.map((v, i) => ({ v, i })).sort((x, y) => y.v - x.v).slice(0, 3).map(({ v, i }) => `${CELLS[i]} ${v}%`);
  const gap = Math.abs(result.refHeight - result.buildHeight) / result.buildHeight > 0.05
    ? `; the reference scaled to the width is ${result.refHeight}px tall, the screenshot ${result.buildHeight}px, only the overlapping part was compared` : "";
  return { file: basename(file), overall: result.overall, cells: Object.fromEntries(CELLS.map((c, i) => [c, result.cells[i]])),
    message: `${basename(file)}: clearly different pixels are ${result.overall}%, the worst cells ${worst.join(", ")}${gap}` };
}

// External encoding also runs asynchronously, so a browser disconnect is not blocked by synchronous encoding.
function runFfmpeg(args, timeout) {
  return new Promise((ok) => {
    const child = spawn("ffmpeg", args, { stdio: ["ignore", "ignore", "pipe"] });
    encoders.add(child);
    let stderr = "", done = false;
    const finish = (status, error) => {
      if (done) return; done = true; clearTimeout(timer); encoders.delete(child);
      ok({ status, stderr, error });
    };
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      finish(null, { code: "ETIMEDOUT" });
      child.stderr.destroy();
    }, timeoutMs(timeout));
    child.stderr.on("data", (data) => { stderr = (stderr + data).slice(-16384); });
    child.once("error", (error) => finish(null, error));
    child.once("close", (code) => finish(code));
  });
}

// ---------- Screen recording ----------
// Keep finite animation intervals even after a short feedback has finished. Runs before page scripts.
function recordTiming() {
  let baseline = new Set(), start = null, end = null, raf, active = true;
  function sample() {
    for (const a of document.getAnimations()) {
      if (baseline.has(a) || !a.effect || !a.playbackRate || typeof a.startTime !== "number") continue;
      const timing = a.effect.getComputedTiming(), rate = a.playbackRate;
      if (!Number.isFinite(timing.endTime) || a.playState === "paused" || !["DocumentTimeline", undefined].includes(a.timeline?.constructor.name)) continue;
      const zero = performance.timeOrigin + a.startTime;
      const first = Math.min(zero + timing.delay / rate, zero + timing.endTime / rate);
      const last = Math.max(zero + timing.delay / rate, zero + timing.endTime / rate);
      start = start === null ? first : Math.min(start, first);
      end = end === null ? last : Math.max(end, last);
    }
  }
  function tick() { if (!active) return; sample(); raf = requestAnimationFrame(tick); }
  window.__oilRecordTiming = {
    reset() { baseline = new Set(document.getAnimations()); start = end = null; },
    read() { if (active) sample(); return { start, end }; },
    stop() { active = false; cancelAnimationFrame(raf); },
  };
  tick();
}
async function frameDifference(first, second) {
  return evaluate(`(async () => {
    const load = (data) => new Promise((ok, no) => { const img = new Image(); img.onload = () => ok(img); img.onerror = () => no(new Error("Cannot decode the last recorded frame")); img.src = "data:image/jpeg;base64," + data; });
    const a = await load(${JSON.stringify(readFileSync(first).toString("base64"))});
    const b = await load(${JSON.stringify(readFileSync(second).toString("base64"))});
    if (a.width !== b.width || a.height !== b.height) return { different: true, dimensions: [a.width, a.height, b.width, b.height] };
    const canvas = document.createElement("canvas"); canvas.width = a.width; canvas.height = a.height;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(a, 0, 0); const p = ctx.getImageData(0, 0, a.width, a.height).data;
    ctx.clearRect(0, 0, a.width, a.height); ctx.drawImage(b, 0, 0); const q = ctx.getImageData(0, 0, b.width, b.height).data;
    const cols = Math.ceil(a.width / 32), tiles = new Uint32Array(cols * Math.ceil(a.height / 32));
    let changed = 0;
    for (let y = 0; y < a.height; y++) for (let x = 0; x < a.width; x++) {
      const i = (y * a.width + x) * 4;
      if ((Math.abs(p[i] - q[i]) + Math.abs(p[i + 1] - q[i + 1]) + Math.abs(p[i + 2] - q[i + 2])) / 3 > 32) {
        changed++; tiles[Math.floor(y / 32) * cols + Math.floor(x / 32)]++;
      }
    }
    const maxTile = tiles.reduce((n, v) => Math.max(n, v), 0);
    return { different: changed >= 32 && (changed / (a.width * a.height) > .005 || maxTile >= 48), changedPixels: changed, maxTilePixels: maxTile, pixelRatio: changed / (a.width * a.height) };
  })()`);
}
function sequenceFrames(frames, finished, count) {
  const start = frames[0].t, duration = Math.max(0, finished - start);
  let index = 0;
  return Array.from({ length: count }, (_, i) => {
    const time = start + duration * i / (count - 1);
    // A screencast emits only changed images: hold the preceding frame, never a future one.
    while (index + 1 < frames.length && frames[index + 1].t <= time) index++;
    return { path: frames[index].name, timeMs: Math.round((time - start) * 1000), sourceTimeMs: Math.max(0, Math.round((frames[index].t - start) * 1000)) };
  });
}
function screencastList(frames, finished) {
  // JPEG's default 25fps time base rounds timestamps and can discard a short feedback frame.
  // Use the same millisecond precision as the durations before resampling the video to 30fps.
  const file = (frame) => `file '${basename(frame.name)}'\noption framerate 1000`;
  // Keep a full 30fps output frame of the final still even when recording ends between ticks.
  return frames.map((f, i) => `${file(f)}\nduration ${Math.max(i === frames.length - 1 ? 0.034 : 0.016, ((frames[i + 1]?.t ?? finished) - f.t)).toFixed(3)}`).join("\n") + `\n${file(frames.at(-1))}\n`;
}
async function record(url, w, h, { steps = [], name = "", entry = flags.has("entry"), zoom = zooms[0] } = {}) {
  const video = `record${name ? "-" + name : ""}.mp4`;
  const motion = `motion${name ? "-" + name : ""}`;
  const frames = [];
  const dir = join(out, name ? `frames-${name}` : "frames");
  mkdirSync(dir, { recursive: true }); temporaryFrames.add(dir);
  let identifier, actionStart, actionEnd, beforeAction, painted = 0;
  const lastAction = steps.findLastIndex((s) => ["click", "dblclick", "drag", "type", "fill", "select", "key"].includes(s.action));
  const captureFrame = async (label) => {
    const { data } = await cdp("Page.captureScreenshot", { format: "jpeg", quality: 88 });
    const frame = { name: join(dir, `${label}.jpg`), t: Date.now() / 1000, source: "Page.captureScreenshot" };
    writeFileSync(frame.name, Buffer.from(data, "base64")); return frame;
  };
  const onFrame = (m) => {
    if (transportFailure || m.sessionId !== sessionId || m.method !== "Page.screencastFrame") return;
    const name = join(dir, `f${String(frames.length).padStart(4, "0")}.jpg`);
    writeFileSync(name, Buffer.from(m.params.data, "base64"));
    frames.push({ name, t: Math.max(frames.at(-1)?.t || 0, m.params.metadata.timestamp), source: "Page.screencastFrame" });
    cdp("Page.screencastFrameAck", { sessionId: m.params.sessionId }).catch(() => {});
  };
  try {
    await setViewport(w, h, zoom);
    ({ identifier } = await cdp("Page.addScriptToEvaluateOnNewDocument", { source: `(${recordTiming.toString()})()` }));
    if (entry) {
      // Give the initial blank page an explicit white background: under a dark system theme the browser paints about:blank dark gray, so the same recording would start differently on another machine.
      await open("data:text/html,<html style='background:%23fff'>", 0);
      // Seed the video with a painted blank page, never the preceding evidence item.
      frames.push(await captureFrame("blank"));
    } else await open(url);
    listeners.push(onFrame);
    await cdp("Page.startScreencast", { format: "jpeg", quality: 88, everyNthFrame: 1 });
    if (entry) {
      await sleep(50);
      await open(url);
      painted = await evaluate(`(() => { const p = performance.getEntriesByName("first-contentful-paint")[0] || performance.getEntriesByType("paint")[0]; return (performance.timeOrigin + (p?.startTime || 0)) / 1000; })()`);
    } else await sleep(500);
    await runSteps(steps, {
      step: async (step, i) => {
        // A later hover or scroll can have its own animation; it is not this action's feedback.
        if (lastAction >= 0 && i > lastAction && ["hover", "scroll"].includes(step.action)) await evaluate(`(__oilRecordTiming.stop(), true)`);
      },
      before: async (_, i) => {
        if (i !== lastAction) return;
        beforeAction = await captureFrame("before-action");
        await evaluate(`(__oilRecordTiming.reset(), true)`);
        actionStart = Date.now() / 1000;
      },
      after: async (_, i) => { if (i === lastAction) actionEnd = Date.now() / 1000; },
    });
    if (entry && lastAction < 0) await settleAnimations(2000);
    await sleep(Number(opt.hold));
    const finished = Date.now() / 1000;
    const final = await captureFrame("hold-end");
    if (final) final.t = finished;
    const streamEnd = frames.filter((frame) => frame.t <= finished).at(-1);
    const warnings = [];
    let consistency = { status: "unavailable", reference: `${motion}-end.jpg` };
    if (streamEnd) {
      const difference = await frameDifference(streamEnd.name, final.name);
      consistency = { status: "matched", reference: `${motion}-end.jpg`, ...difference };
      if (difference.different) {
        // Confirm the page is still before attributing the mismatch to the stream. No frame comparison can prove intermediate motion is correct.
        await sleep(100);
        const verification = await captureFrame("verification");
        const stability = await frameDifference(final.name, verification.name);
        consistency.status = stability.different ? "moving" : "mismatch";
        if (!stability.different) {
          const original = `record${name ? "-" + name : ""}-stream-end.jpg`;
          writeFileSync(join(out, original), readFileSync(streamEnd.name));
          consistency.original = original;
          warnings.push(`The last recorded frame differs clearly from the still screenshot and may not be fully captured; the still final state is whatever ${motion}-end.jpg shows, it was filled in as the video's last frame, and the original last frame is kept in ${original}; rerecord the transition separately: ${currentRetryCommand} --hold 2000`);
        }
      }
    }
    const feedback = await evaluate(`__oilRecordTiming.read()`);
    const issues = await check();
    await cdp("Page.stopScreencast");
    listeners.splice(listeners.indexOf(onFrame), 1);
    if (!frames.length) throw new Error("The screen recording captured no frames");
    if (final) {
      // The stream may deliver a frame from after --hold while checks are running.
      while (frames.length > 1 && frames.at(-1).t > finished) frames.pop();
      // Plain recordings keep their original head/middle/tail samples when the two paths agree.
      if (entry || lastAction >= 0 || consistency.different) frames.push(final);
    }
    const nearest = (time, pool = frames) => pool.reduce((best, f) => Math.abs(f.t - time) < Math.abs(best.t - time) ? f : best);
    let pick, sampling;
    if (lastAction >= 0) {
      const from = Math.max(actionStart, (feedback.start ?? actionStart * 1000) / 1000);
      const to = Math.max(from, Math.min(finished, (feedback.end ?? (actionEnd * 1000 + 200)) / 1000));
      const candidates = [...frames.filter((f) => f.t >= actionStart && f.t <= finished), final];
      pick = { start: beforeAction, mid: nearest((from + to) / 2, candidates), end: final };
      sampling = { mode: "action", step: lastAction + 1, action: steps[lastAction].action, raw: steps[lastAction].raw };
    } else if (entry) {
      const content = frames.filter((f) => f.t >= painted);
      const from = content[0]?.t ?? final.t;
      const to = Math.max(from, Math.min(finished, (feedback.end ?? finished * 1000) / 1000));
      pick = { start: content[0] || final, mid: nearest((from + to) / 2, [...content, final]), end: final };
      sampling = { mode: "entry" };
    } else {
      pick = { start: frames[0], mid: frames[Math.floor(frames.length / 2)], end: frames[frames.length - 1] };
      sampling = { mode: "recording" };
    }
    for (const [k, f] of Object.entries(pick)) writeFileSync(join(out, `${motion}-${k}.jpg`), readFileSync(f.name));
    const frameReport = Object.fromEntries(Object.entries(pick).map(([k, f]) => [k, {
      file: `${motion}-${k}.jpg`, source: f.source, timeMs: Math.max(0, Math.round((f.t - frames[0].t) * 1000)),
    }]));
    const details = { frames: frameReport, sampling, consistency, warnings, durationMs: Math.round((finished - frames[0].t) * 1000) };
    let sequenceMessage = "";
    if (opt.frames !== undefined) {
      const samples = sequenceFrames(frames, finished, Number(opt.frames));
      const sequence = await during(`${currentContext} / screen-recording frame sequence`, () => composeImages(samples.map((frame) => ({ ...frame, label: `${(frame.timeMs / 1000).toFixed(3)} s` })), join(out, `${motion}-sequence.png`), Number(opt.columns || Math.min(4, samples.length))));
      details.sequence = { ...sequence, frames: samples.map(({ path, ...time }) => time) };
      sequenceMessage = ` and ${sequence.file}`;
    }
    if (opt.frames !== undefined && !flags.has("record")) return { issues, ...details, message: `Sequence image: ${details.sequence.file} (${(finished - frames[0].t).toFixed(1)} s), no video encoded` };
    const ffmpeg = (await runFfmpeg(["-version"], 5000)).status === 0;
    if (!ffmpeg) return { issues, ...details, failed: true, message: `Screen recording: ffmpeg is not installed, only the three frames ${motion}-start/mid/end.jpg were kept${sequenceMessage}` };
    // Generated basenames are safe for concat's quoting, even when --out contains an apostrophe.
    // Keep the final still frame through the end of --hold; screencasts only emit changed frames.
    const list = screencastList(frames, finished);
    writeFileSync(join(dir, "list.txt"), list);
    const r = await runFfmpeg(["-y", "-v", "error", "-f", "concat", "-safe", "0", "-i", join(dir, "list.txt"),
      "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,fps=30", "-pix_fmt", "yuv420p", join(out, video)], 60000);
    if (r.status !== 0) return { issues, ...details, failed: true, message: `Screen recording: ffmpeg encoding failed (${r.error?.code === "ETIMEDOUT" ? `not finished within ${60 * timeoutScale} seconds` : r.error?.message || r.stderr.trim().split("\n").pop()}), the three frames ${motion}-start/mid/end.jpg were kept${sequenceMessage}` };
    rmSync(dir, { recursive: true, force: true });
    return { issues, ...details, message: `Screen recording: ${video} (${(finished - frames[0].t).toFixed(1)} s) and ${motion}-start/mid/end.jpg${sequenceMessage}` };
  } finally {
    const index = listeners.indexOf(onFrame); if (index >= 0) listeners.splice(index, 1);
    try { if (!transportFailure && !browserNeedsRestart) await cdp("Page.stopScreencast"); }
    finally {
      try {
        if (!transportFailure && !browserNeedsRestart) {
          await evaluate(`(window.__oilRecordTiming?.stop(), delete window.__oilRecordTiming, true)`);
          if (identifier) await cdp("Page.removeScriptToEvaluateOnNewDocument", { identifier });
        }
      } finally { rmSync(dir, { recursive: true, force: true }); temporaryFrames.delete(dir); }
    }
  }
}


// ---------- Motion probe ----------
// Runs before page scripts: records which elements animate in each phase and how far they move.
const MOTION_PROBE = `(() => {
  if (window.__oilMotion) return;
  const tracked = new Map();
  let phase = "load";
  const seen = new Set();
  function touch(el, source) {
    if (!(el instanceof Element) || el.id === "oil-mask") return;
    let t = tracked.get(el);
    if (!t) { if (tracked.size >= 400) return; t = { phases: {} }; tracked.set(el, t); }
    let p = t.phases[phase];
    if (!p) p = t.phases[phase] = { first: null, last: null, frames: 0, move: 0, size: 0, opacity: 0, sources: new Set() };
    p.sources.add(source);
    if (source.startsWith("js:")) t.lastJs = performance.now();
  }
  addEventListener("animationstart", (e) => touch(e.target, "css:" + e.animationName), true);
  addEventListener("transitionrun", (e) => touch(e.target, "transition:" + e.propertyName), true);
  new MutationObserver((list) => { for (const m of list) touch(m.target, "js:" + m.attributeName); })
    .observe(document, { subtree: true, attributes: true, attributeFilter: ["style", "transform", "viewBox", "d", "x", "y", "cx", "cy", "r", "points", "opacity", "stroke-dashoffset"] });
  // The first-screen phase is measured in viewport coordinates: a pinned stage does not count as moving, only layer changes inside the stage do.
  function read(el) {
    const r = el.getBoundingClientRect();
    const page = phase === "hero" ? 0 : 1;
    return { x: r.left + scrollX * page, y: r.top + scrollY * page, w: r.width, h: r.height, o: +getComputedStyle(el).opacity };
  }
  function sample() {
    if (document.getAnimations) for (const a of document.getAnimations()) {
      if (a.playState !== "running" || !a.effect || !a.effect.target) continue;
      const tl = a.timeline && a.timeline.constructor && a.timeline.constructor.name;
      const scrollLinked = tl === "ScrollTimeline" || tl === "ViewTimeline";
      if (scrollLinked) touch(a.effect.target, "scroll-timeline:" + (a.animationName || "animation"));
      else if (!seen.has(a)) { seen.add(a); if (!a.animationName && !a.transitionProperty) touch(a.effect.target, "waapi"); }
    }
    for (const [el, t] of tracked) {
      const p = t.phases[phase];
      if (!p || !el.isConnected) continue;
      const now = read(el);
      if (!p.first) { p.first = p.last = now; continue; }
      const l = p.last;
      if (Math.abs(now.x - l.x) + Math.abs(now.y - l.y) + Math.abs(now.w - l.w) + Math.abs(now.h - l.h) > 0.1 || Math.abs(now.o - l.o) > 0.005) p.frames++;
      p.last = now;
      p.move = Math.max(p.move, Math.hypot(now.x - p.first.x, now.y - p.first.y));
      p.size = Math.max(p.size, Math.abs(now.w - p.first.w) / Math.max(1, p.first.w), Math.abs(now.h - p.first.h) / Math.max(1, p.first.h));
      p.opacity = Math.max(p.opacity, Math.abs(now.o - p.first.o));
    }
    requestAnimationFrame(sample);
  }
  requestAnimationFrame(sample);
  window.__oilMotion = {
    setPhase(next) { phase = next; },
    summary(name) {
      const items = [];
      for (const [el, t] of tracked) {
        const p = t.phases[name];
        if (!p) continue;
        const label = el.tagName.toLowerCase() + (el.id ? "#" + el.id : "") + (typeof el.className === "string" && el.className.trim() ? "." + el.className.trim().split(/\\s+/).slice(0, 2).join(".") : "");
        const infinite = el.getAnimations ? el.getAnimations().some((a) => a.effect && a.effect.getTiming && a.effect.getTiming().iterations === Infinity) : false;
        const loop = infinite || (t.lastJs && performance.now() - t.lastJs < 250);
        if (p.frames < 3) continue; // one-off jumps are state writes, not motion
        items.push({ el: label, move: Math.round(p.move), size: +p.size.toFixed(3), opacity: +p.opacity.toFixed(2), loop: !!loop, sources: [...p.sources].slice(0, 3) });
      }
      const visible = items.filter((i) => ((name !== "scroll" && name !== "hero") || !i.loop) && (i.move >= 1 || i.size >= 0.005 || i.opacity >= 0.05 || i.sources.some((s) => s.startsWith("scroll-timeline"))));
      visible.sort((a, b) => (b.move + b.size * 400 + b.opacity * 40) - (a.move + a.size * 400 + a.opacity * 40));
      return {
        elements: visible.length,
        loops: visible.filter((i) => i.loop).length,
        maxMove: Math.max(0, ...visible.map((i) => i.move)),
        maxSize: Math.max(0, ...visible.map((i) => i.size)),
        maxOpacity: Math.max(0, ...visible.map((i) => i.opacity)),
        top: visible.slice(0, 8),
      };
    },
  };
})()`;

async function probeMotion(url, w, h, steps = []) {
  const { identifier } = await cdp("Page.addScriptToEvaluateOnNewDocument", { source: MOTION_PROBE });
  try {
    problems = [];
    await setViewport(w, h, 1);
    await open(url);
    await sleep(1200);
    const phases = { load: await evaluate(`__oilMotion.summary("load")`) };
    if (steps.length) {
      await evaluate(`__oilMotion.setPhase("steps"), true`);
      await runSteps(steps);
      await sleep(900);
      phases.steps = await evaluate(`__oilMotion.summary("steps")`);
    }
    await evaluate(`(scrollTo(0, 0), __oilMotion.setPhase("hero"), true)`);
    await sleep(150);
    const height = await evaluate(`document.documentElement.scrollHeight - innerHeight`);
    const scrollable = height > 4;
    const heroEnd = Math.min(height, Math.round(h * 1.5));
    for (let y = 0; y <= heroEnd; y += Math.round(h / 10)) { await evaluate(`scrollTo(0, ${y}), true`); await sleep(70); }
    await sleep(400);
    phases.hero = await evaluate(`__oilMotion.summary("hero")`);
    await evaluate(`(__oilMotion.setPhase("scroll"), true)`);
    for (let y = heroEnd; y < height; y += Math.round(h / 4)) { await evaluate(`scrollTo(0, ${y}), true`); await sleep(90); }
    await evaluate(`scrollTo(0, ${height}), true`);
    await sleep(600);
    phases.scroll = await evaluate(`__oilMotion.summary("scroll")`);

    const issues = [];
    const names = { load: "first entry", steps: "--steps actions", hero: "first-screen scroll", scroll: "top-to-bottom scroll" };
    const weak = (p) => p.maxMove < 4 && p.maxSize < 0.02 && p.maxOpacity < 0.3;
    for (const [k, p] of Object.entries(phases)) {
      // First-screen depth is an optional technique: only report layer count and amplitude for pages that chose it to check; not recorded as an issue.
      if (k === "hero") {
        p.layers = p.top.filter((i) => i.size >= 0.05 || i.move >= h * 0.05).length;
        continue;
      }
      if (k === "scroll") {
        p.scrollable = scrollable;
        if (!p.elements && scrollable) issues.push("Scroll: no change appearing with scrolling was detected; landing, brand, launch and exhibition pages need a scroll narrative");
        continue;
      }
      if (!p.elements) issues.push(`${names[k]}: no animation detected${k === "load" && !steps.length ? "; interaction motion needs --steps to be detected" : ""}`);
      else if (p.loops === p.elements) issues.push(`${names[k]}: only continuously looping animation, no one-off ${k === "load" ? "entrance" : "feedback"}`);
      else if (weak(p)) issues.push(`${names[k]}: animation amplitude too small to notice (max displacement ${p.maxMove}px, size change ${(p.maxSize * 100).toFixed(1)}%, opacity change ${p.maxOpacity})`);
    }
    const brief = (k, p) => k === "scroll" && !p.scrollable ? "the page does not scroll, scroll check skipped" : k === "hero" ? `first-screen scroll: ${p.layers} layer(s) changing, max scale ${(p.maxSize * 100).toFixed(1)}%, max displacement ${p.maxMove}px`
      : `${names[k]}: ${p.elements} element(s) moving, max displacement ${p.maxMove}px, opacity change ${p.maxOpacity}`;
    return { phases, issues: [...problems, ...issues], message: "Motion probe: " + Object.entries(phases).map(([k, p]) => brief(k, p)).join("; ") };
  } finally { await cdp("Page.removeScriptToEvaluateOnNewDocument", { identifier }); }
}

// ---------- Main flow ----------
const bases = [];
for (const candidate of targets) bases.push(await resolveTarget(candidate.target));
let base = bases[0], activeTarget = targets[0];
const withState = (s) => {
  const u = new URL(base);
  const query = new URLSearchParams(opt.query || "");
  for (const key of new Set(query.keys())) u.searchParams.delete(key);
  for (const [key, value] of query) u.searchParams.append(key, value);
  if (s) u.searchParams.set(opt.param, s);
  return u.toString();
};
const report = [], lines = [];
const usedFiles = new Set();
const targetShots = [];
const autoSheet = targets.length > 1 && !flags.has("no-sheet") && (!captureMotion || flags.has("evidence"));
if (autoSheet) usedFiles.add("sheet.png");
const candidatePrefix = () => batchMode ? targetStem(activeTarget) : "";
function reserveFamily(preferred, files) {
  let name = preferred, n = 2;
  while (files(name).some((file) => usedFiles.has(file))) name = `${preferred ? preferred + "-" : ""}${n++}`;
  files(name).forEach((file) => usedFiles.add(file));
  if (name !== preferred) notices.push(`File name conflict, disambiguated: ${files(preferred)[0]} → ${files(name)[0]}`);
  return name;
}
saveFatalReport = (error) => {
  report.push({ file: "browser", failed: true, issues: [...problems, error.message] });
  writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2));
};
const evidence = flags.has("evidence");
// One completed item produces one stderr progress line; stdout keeps its existing summary.
let completed = 0, progressTotal = 0;
function progress(file, failed = false) {
  console.error(`[${++completed}/${progressTotal}] ${file} ${failed === "skipped" ? "skipped, recorded in the report" : failed ? "failed, recorded in the report" : "done"}`);
}
function skipped(file, metadata, reason) {
  report.push({ file, ...metadata, skipped: true, issues: [reason] });
  lines.push(`${file}  ⚠ skipped: ${reason}`); progress(file, "skipped");
}
function retryItem(file, metadata, extra = "") {
  const group = groups.find((g) => g.reportName === (metadata.group || "") && !(evidence && file.endsWith(".png")));
  const steps = group?.steps.length ? (group.reportName ? group.reportName + ": " : "") + group.steps.map((s) => s.raw).join("; ") : "";
  const variant = file.endsWith("-masked.png") ? " --mask" : file.endsWith("-marked.png") ? ` --mark ${quoteArg(opt.mark)}` : file.endsWith("-compare.png") ? ` --compare ${quoteArg(refImage)}` : "";
  const isSheet = file.endsWith(".png") && metadata.state === undefined && states.length > 1;
  if (autoSheet && file === "sheet.png") return `node ${quoteArg(resolve(process.argv[1]))} ${args.map(quoteArg).join(" ")} --timeout-scale 2`;
  const command = stitching ? retryCommand : `node ${quoteArg(resolve(process.argv[1]))} ${quoteArg(activeTarget.target)} --timeout-scale 2`;
  return command + ` --out ${quoteArg(out)}${metadata.size ? ` --size ${quoteArg(metadata.size)}` : ""}${metadata.zoom ? ` --zoom ${metadata.zoom}` : ""}` +
    (metadata.state !== null && metadata.state !== undefined ? ` --states ${quoteArg(metadata.state)} --param ${quoteArg(opt.param)}` : "") +
    (isSheet ? ` --states ${quoteArg(states.join(","))} --param ${quoteArg(opt.param)} --sheet` : "") + variant +
    (opt.selector ? ` --selector ${quoteArg(opt.selector)}` : "") + (flags.has("thumb") ? " --thumb" : "") +
    (opt.query ? ` --query ${quoteArg(opt.query)}` : "") + (steps ? ` --steps ${quoteArg(steps)}` : "") +
    (file.startsWith("motion-probe") ? " --motion" : extra) + (flags.has("full") && file.endsWith(".png") ? " --full" : "");
}
async function item(file, metadata, work, extra = "") {
  currentRetryCommand = retryItem(file, metadata, extra);
  let failed = false;
  const firstResult = report.length;
  const reopened = browserNeedsRestart;
  if (reopened) await restartBrowser();
  try { await during(file, () => work(reopened)); }
  catch (error) {
    if (transportFailure) throw error;
    report.push({ file, ...metadata, failed: true, issues: [...problems, error.message] });
    lines.push(`${file}  ⚠ failed: ${error.message}`); process.exitCode = 1; failed = true;
    // Ordinary one-item failures retain their old stderr diagnostic; batches can finish the rest.
    console.error(`shoot: ${error.message}`);
  }
  progress(file, failed || report.slice(firstResult).some((r) => r.failed));
}
async function captureBatch(selectedStates, selectedZooms, selectedGroups, useMask, useSheet) {
  for (const { w, h } of sizes) for (const zoom of selectedZooms) for (const group of selectedGroups) {
    const shots = [], masked = [];
    const suffix = [group.id, sizes.length > 1 ? `${w}x${h}` : "", zoom !== 1 ? `@${zoom}x` : ""].filter(Boolean).join("-");
    for (const stateIndex of selectedStates) {
      const state = states[stateIndex];
      const preferred = [candidatePrefix(), batchMode && state === null ? "" : stateIds[stateIndex], suffix].filter(Boolean).join("-");
      const name = reserveFamily(preferred, (stem) => [`${stem}.png`, ...(useMask ? [`${stem}-masked.png`] : []), ...(marks.length ? [`${stem}-marked.png`] : []), ...(refImage ? [`${stem}-compare.png`] : [])]);
      const meta = { ...(batchMode ? { target: activeTarget.target, name: activeTarget.name || targetStem(activeTarget) } : {}), state, size: `${w}x${h}`, zoom, ...(group.reportName ? { group: group.reportName } : {}) };
      const thumb = flags.has("thumb");
      const settleBudget = thumb ? 300 : 2000;
      const prepare = async () => {
        problems = [];
        await setViewport(w, h, zoom); await open(withState(state));
        let waited = await settleAnimations(settleBudget);
        await runSteps(group.steps);
        waited += await settleAnimations(settleBudget - waited); return waited;
      };
      let entry;
      const file = join(out, `${name}.png`);
      await item(`${name}.png`, meta, async () => {
        const animationWaitMs = await prepare();
        const note = flags.has("full") && !selector ? await fullPageNote() : "";
        await screenshot(file, flags.has("full"), selector ? await selectorClip() : thumb ? { x: 0, y: 0, width: w, height: h, scale: 0.5 } : null);
        const issues = await check(), hints = thumb ? [] : await lint();
        entry = { file: basename(file), ...meta, ...(thumb ? { thumb: true } : {}), animationWaitMs, issues, lint: hints, ...(note ? { note } : {}) };
        lines.push(`${basename(file)}${issues.length ? "  ⚠ " + issues.join("; ") : ""}${hints.length ? "  ◇ readability hints: " + lintLine(hints) : ""}`);
        report.push(entry); shots.push({ path: file, label: state || "page" });
        if (batchMode) targetShots.push({ path: file, label: [meta.name, state, suffix].filter(Boolean).join(" · ") });
      });
      if (!shots.some((shot) => basename(shot.path) === `${name}.png`)) {
        for (const extra of [marks.length && "marked", useMask && "masked", refImage && "compare"].filter(Boolean)) {
          skipped(`${name}-${extra}.png`, meta, `the original screenshot ${name}.png failed, so this item cannot be produced`);
        }
        continue;
      }
      if (marks.length) await item(`${name}-marked.png`, meta, async (retried) => {
        if (retried) await prepare();
        try { await mark(); lines.push(basename(await screenshot(join(out, `${name}-marked.png`), flags.has("full"), selector ? await selectorClip() : null))); }
        finally { if (!browserNeedsRestart) await unmark(); }
      });
      if (useMask) await item(`${name}-masked.png`, meta, async (retried) => {
        if (retried) await prepare();
        try {
          await mask(); await sleep(60);
          masked.push({ path: await screenshot(join(out, `${name}-masked.png`), flags.has("full"), selector ? await selectorClip() : null), label: state || "page" });
          lines.push(`${name}-masked.png`);
        } finally { if (!browserNeedsRestart) await evaluate(`(document.getElementById("oil-mask")?.remove(), true)`); }
      });
      if (refImage) await item(`${name}-compare.png`, meta, async () => {
        const result = await compare(file, refImage, join(out, `${name}-compare.png`));
        entry.compare = { file: result.file, overall: result.overall, cells: result.cells }; lines.push(result.message);
      });
    }
    if (useSheet && !flags.has("no-sheet") && selectedStates.length > 1) {
      const sheetSuffixParts = [group.id, sizes.length > 1 ? `${w}x${h}` : "", selectedZooms.length > 1 && zoom !== 1 ? `@${zoom}x` : ""].filter(Boolean);
      const preferred = `${candidatePrefix() ? candidatePrefix() + "-" : ""}sheet${sheetSuffixParts.length ? "-" + sheetSuffixParts.join("-") : ""}`;
      const sheetName = reserveFamily(preferred, (stem) => [`${stem}.png`, ...(useMask ? [`${stem}-masked.png`] : [])]);
      const meta = { size: `${w}x${h}`, zoom, ...(group.reportName ? { group: group.reportName } : {}) };
      if (shots.length > 1) await item(`${sheetName}.png`, meta, async () => {
        lines.push(basename(await sheet(shots, join(out, `${sheetName}.png`), w, h)));
      });
      else skipped(`${sheetName}.png`, meta, `only ${shots.length} successful screenshot(s) received, a side-by-side sheet needs at least 2`);
      if (useMask) {
        if (masked.length > 1) await item(`${sheetName}-masked.png`, meta, async () => {
          lines.push(basename(await sheet(masked, join(out, `${sheetName}-masked.png`), w, h)));
        });
        else skipped(`${sheetName}-masked.png`, meta, `only ${masked.length} successful masked image(s) received, a side-by-side sheet needs at least 2`);
      }
    }
  }
}
async function motionBatch() {
  for (const group of groups.length ? groups : [{ id: "", reportName: "", steps: [] }]) {
    const file = `${candidatePrefix() ? candidatePrefix() + "-" : ""}motion-probe${group.id ? "-" + group.id : ""}`;
    const meta = { state: states[0], size: `${sizes[0].w}x${sizes[0].h}`, zoom: 1, ...(group.reportName ? { group: group.reportName } : {}) };
    await item(file, meta, async () => {
      const result = await probeMotion(withState(states[0]), sizes[0].w, sizes[0].h, group.steps);
      lines.push(result.message + (result.issues.length ? "  ⚠ " + result.issues.join("; ") : ""));
      report.push({ file, ...meta, motion: result.phases, issues: result.issues });
    });
  }
}
async function recording(group, entry, zoom, multipleZooms = false) {
  const preferred = [candidatePrefix(), group.id, multipleZooms && zoom !== 1 ? `@${zoom}x` : ""].filter(Boolean).join("-");
  const name = reserveFamily(preferred, (stem) => [`record${stem ? "-" + stem : ""}.mp4`, ...["start", "mid", "end"].map((frame) => `motion${stem ? "-" + stem : ""}-${frame}.jpg`), ...(opt.frames !== undefined ? [`motion${stem ? "-" + stem : ""}-sequence.png`] : [])]);
  const file = `motion${name ? "-" + name : ""}-end.jpg`;
  const meta = { state: states[0], size: `${sizes[0].w}x${sizes[0].h}`, zoom,
    ...((group.reportName || group.id) ? { group: group.reportName || group.id } : {}) };
  await item(file, meta, async () => {
    problems = [];
    const result = await record(withState(states[0]), sizes[0].w, sizes[0].h, { name, steps: group.steps, entry, zoom });
    lines.push(result.message);
    for (const warning of result.warnings || []) lines.push(`⚠ ${warning}`);
    report.push({ file, ...meta, issues: result.issues, frames: result.frames, sampling: result.sampling, durationMs: result.durationMs, ...(result.sequence ? { sequence: result.sequence } : {}), ...(result.consistency ? { consistency: result.consistency } : {}), ...(result.warnings?.length ? { warnings: result.warnings } : {}), ...(result.failed ? { failed: true } : {}) });
    if (evidence && result.failed) { report.at(-1).issues.push(result.message); process.exitCode = 1; }
  }, `${opt.frames !== undefined ? ` --frames ${opt.frames}` : ""}${flags.has("record") || opt.frames === undefined ? " --record" : ""}${entry ? " --entry" : ""}`);
}
const shotCount = (n, z, g, mask, sheet) => sizes.length * z * g * (n * (1 + Number(mask) + Number(marks.length > 0) + Number(!!refImage)) + (sheet && !flags.has("no-sheet") && n > 1 ? 1 + Number(mask) : 0));
const batchMask = states.length > 1 || flags.has("mask");
progressTotal = evidence
  ? (suppliedOptions.has("zoom") ? shotCount(states.length, zooms.length, 1, batchMask, states.length > 1) : shotCount(states.length, 1, 1, batchMask, states.length > 1) + shotCount(1, 1, 1, flags.has("mask"), false)) + Math.max(1, groups.length) + 1 + groups.length
  : (flags.has("motion") ? Math.max(1, groups.length) : 0) + (captureMotion ? zooms.length * Math.max(1, groups.length) : shotCount(states.length, zooms.length, Math.max(1, groups.length), flags.has("mask"), flags.has("sheet")));
progressTotal = progressTotal * Math.max(1, targets.length) + Number(autoSheet);
try {
  if (stitching) {
    progressTotal = 1;
    await item("stitch.png", {}, async () => {
      const result = await composeImages(stitchInputs, join(out, "stitch.png"), Number(opt.columns || 2), opt.crop);
      report.push({ ...result, issues: [] });
      lines.push(`Stitch: ${result.file} (${result.width}×${result.height}, ${result.columns} columns)`);
    });
  } else {
    for (const [index, candidate] of targets.entries()) {
      base = bases[index]; activeTarget = candidate;
      if (evidence) {
        const plain = [{ id: "", reportName: "", steps: [] }];
        if (suppliedOptions.has("zoom")) {
          await captureBatch(states.map((_, i) => i), zooms, plain, states.length > 1 || flags.has("mask"), states.length > 1);
        } else {
          await captureBatch(states.map((_, i) => i), [1], plain, states.length > 1 || flags.has("mask"), states.length > 1);
          await captureBatch([0], [2], plain, flags.has("mask"), false);
        }
        await motionBatch();
        // Avoid collisions with a user group named entry.
        let entryId = "entry";
        while (groups.some((g) => g.id === entryId)) entryId += "-appearance";
        await recording({ id: entryId, reportName: entryId, steps: [] }, true, 1);
        for (const group of groups) await recording(group, false, 1);
      } else {
        if (flags.has("motion")) await motionBatch();
        if (captureMotion) {
          for (const zoom of zooms) for (const group of groups.length ? groups : [{ id: "", reportName: "", steps: [] }]) await recording(group, flags.has("entry"), zoom, zooms.length > 1);
        } else await captureBatch(states.map((_, i) => i), zooms, groups.length ? groups : [{ id: "", reportName: "", steps: [] }], flags.has("mask"), flags.has("sheet"));
      }
    }
    if (autoSheet) {
      if (targetShots.length > 1) await item("sheet.png", {}, async () => {
        const result = await composeImages(targetShots, join(out, "sheet.png"), targetShots.length);
        report.push({ ...result, issues: [] }); lines.push("sheet.png");
      });
      else skipped("sheet.png", {}, `only ${targetShots.length} successful screenshot(s) received, a side-by-side sheet needs at least 2`);
    }
  }
} catch (error) { if (!transportFailure) console.error(`shoot: ${error.message}`); process.exitCode = 1; }
writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2));
console.log(`Output directory: ${out}`);
for (const notice of notices) console.log(`- ${notice}`);
for (const l of lines) console.log(`- ${l}`);
const total = report.reduce((n, r) => n + r.issues.length, 0);
if (report.length) console.log(total ? `Found ${total} issue(s), see report.json` : `Checks passed: no console errors, horizontal overflow or images that failed to load${flags.has("motion") ? ", and all three motion phases were detected" : ""}`);
const hinted = [...new Set(report.flatMap((r) => (r.lint || []).map((i) => i.label)))];
if (hinted.length) console.log(`Readability and rendering hints, ${hinted.length} kind(s): ${hinted.join(", ")}. See lint in report.json`);
const reviewerManual = resolve(dirname(process.argv[1]), "../references/reviewer-manual.md");
if (evidence && existsSync(reviewerManual)) console.log(`Review handoff: pass ${reviewerManual} and the evidence directory ${out} to an independent reviewing sub-agent`);
finishing = true;
await cleanup();
process.exit(process.exitCode || 0);
