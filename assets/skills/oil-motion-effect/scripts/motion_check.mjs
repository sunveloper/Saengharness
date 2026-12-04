#!/usr/bin/env node
// Motion check: static style scan + record animations on the real running page + slowed frame-by-frame screenshots, with a plain-language report.
// Depends on no framework or model; any agent can call it, and it can run in CI.
//
// Usage:
//   node scripts/motion_check.mjs <page path or URL> [options]
//   --action "click:selector"  click (including the press feedback check), repeatable
//   --action "hover:selector"  hover; "unhover" moves away
//   --action "spam:selector"   5 rapid clicks, checks whether it can be interrupted
//   --action "key:Escape"      key press; "scroll:pixels" scrolls to a position; "wait:ms"
//   --viewport 1440x900        viewport, default 1440x900; 390x844 for phones
//   --out dir                  output dir for frame sheets, default ./motion-check
//   --slow 10                  slow-down factor for frame screenshots, default 10
//   --no-scroll                skip the scroll check; --no-reduced skips the reduced-motion check
//   --timeline 6000[@selector] screenshots in real time for 6 s (optionally one element only), for autoplay, carousels and timer-driven animation; repeatable
//   --scroll-film selector     12 frames across scroll progress 0→100%, then one frame scrolled back to 50%, for scroll-driven animation and one takes; repeatable
//   --plan motion-plan.json    accept item by item against a motion plan (format in references/check.md)
//   --audit                    audit: finds dialogs, drawers, menus, dropdowns, tabs, accordions and primary buttons, checks each in depth,
//                              and writes motion-plan.draft.json in the output dir (run this first when improving an existing project)
//   --json                     JSON output
// Exit codes: 0 no serious issue; 1 serious issues; 2 usage or runtime error.
// Limits: records only browser animations (CSS transitions, CSS animations, Web Animations, and motion libraries built on them);
// animations that change styles from JS each frame (hand-written requestAnimationFrame, some GSAP usage) show only in the frame sheets, not in the stats.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));
const withTimeout = (promise, ms, label) => Promise.race([promise, sleep(ms).then(() => { throw new Error(`${label} timed out`); })]);
const LAYOUT_PROPS = /^(width|height|top|left|right|bottom|inset|margin.*|padding.*|max-height|max-width|min-height|min-width)$/;

// ---------- Chrome ----------

function findChrome() {
  if (process.env.CHROME_PATH && existsSync(process.env.CHROME_PATH)) return process.env.CHROME_PATH;
  const candidates = {
    darwin: ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Chromium.app/Contents/MacOS/Chromium", "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
    win32: [`${process.env.PROGRAMFILES}\\Google\\Chrome\\Application\\chrome.exe`, `${process.env["PROGRAMFILES(X86)"]}\\Google\\Chrome\\Application\\chrome.exe`, `${process.env.LOCALAPPDATA}\\Google\\Chrome\\Application\\chrome.exe`],
  }[process.platform] || [];
  for (const path of candidates) if (path && existsSync(path)) return path;
  for (const name of ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge"]) {
    const found = spawnSync(process.platform === "win32" ? "where.exe" : "which", [name], { encoding: "utf8" });
    if (found.status === 0 && found.stdout.trim()) return found.stdout.trim().split(/\r?\n/)[0];
  }
  throw new Error("No Chrome, Chromium or Edge found; install one, or set the CHROME_PATH environment variable.");
}

async function launch() {
  const profile = mkdtempSync(join(tmpdir(), "oil-motion-check-"));
  const chrome = spawn(findChrome(), ["--headless=new", "--use-mock-keychain", "--password-store=basic", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--hide-scrollbars", "about:blank"], { stdio: "ignore" });
  const portFile = join(profile, "DevToolsActivePort");
  // When the machine is busy (parallel tests in CI, cold start) Chrome starts slowly; waiting longer beats a false startup failure
  for (let i = 0; i < 300 && !existsSync(portFile); i++) await sleep(100);
  if (!existsSync(portFile)) throw new Error("Chrome did not open its debugging port within 30 seconds.");
  const [port, path] = readFileSync(portFile, "utf8").trim().split("\n");
  const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
  await new Promise((ok, fail) => { ws.onopen = ok; ws.onerror = () => fail(new Error("Cannot connect to the Chrome debugging port.")); });
  let id = 0;
  const pending = new Map(), listeners = new Set();
  ws.onmessage = ({ data }) => {
    const msg = JSON.parse(data);
    if (msg.id && pending.has(msg.id)) {
      const { ok, fail } = pending.get(msg.id);
      pending.delete(msg.id);
      msg.error ? fail(new Error(msg.error.message)) : ok(msg.result);
    } else for (const fn of listeners) fn(msg);
  };
  const send = (method, params = {}, sessionId) => new Promise((ok, fail) => {
    const msgId = ++id;
    pending.set(msgId, { ok, fail });
    ws.send(JSON.stringify({ id: msgId, method, params, ...(sessionId ? { sessionId } : {}) }));
  });
  async function close() {
    const exited = chrome.exitCode !== null ? Promise.resolve() : new Promise((ok) => chrome.once("exit", ok));
    try { await Promise.race([send("Browser.close"), sleep(2000)]); } catch {}
    ws.close();
    await Promise.race([exited, sleep(3000)]);
    chrome.kill();
    for (let i = 0; i < 10; i++) { try { rmSync(profile, { recursive: true, force: true }); break; } catch { await sleep(300); } }
  }
  return { send, listeners, close };
}

// Slowing animations (Animation.setPlaybackRate) also slows the timestamps requestAnimationFrame callbacks receive, while performance.now() does not change.
// The common page pattern "start from performance.now(), subtract callback timestamps each frame" then computes negative progress (numbers run backward, dialogs stuck transparent).
// Replace callback timestamps with performance.now() everywhere: animations that change styles from script each frame play at real speed, not slowed, and compute correctly.
const RAF_CLOCK = String.raw`(() => {
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (cb) => raf(() => cb(performance.now()));
})()`;

// One page session: records animations, console errors and long frames.
async function openPage(browser, { width, height, reduced = false }) {
  const { targetId } = await browser.send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await browser.send("Target.attachToTarget", { targetId, flatten: true });
  const send = (method, params) => browser.send(method, params, sessionId);
  const page = { send, targetId, animations: [], errors: [], frames: [], loaded: false, recording: null };
  const onEvent = async (msg) => {
    if (msg.sessionId !== sessionId) return;
    const p = msg.params;
    if (msg.method === "Page.loadEventFired") page.loaded = true;
    if (msg.method === "Runtime.exceptionThrown") page.errors.push(p.exceptionDetails.exception?.description || p.exceptionDetails.text);
    if (msg.method === "Runtime.consoleAPICalled" && p.type === "error") page.errors.push(p.args.map((a) => a.value ?? a.description ?? "").join(" "));
    if (msg.method === "Animation.animationStarted") {
      const a = p.animation;
      const record = { at: Date.now(), type: a.type, name: a.name, duration: a.source?.duration ?? 0, delay: a.source?.delay ?? 0, iterations: a.source ? (a.source.iterations ?? Infinity) : 1, easing: a.source?.easing ?? "", backendNodeId: a.source?.backendNodeId, target: null, props: [], minScale: null, area: 0 };
      page.animations.push(record);
      try {
        const { remoteObject } = await send("Animation.resolveAnimation", { animationId: a.id });
        const { result } = await send("Runtime.callFunctionOn", { objectId: remoteObject.objectId, returnByValue: true, functionDeclaration: DESCRIBE_ANIMATION });
        Object.assign(record, result.value || {});
      } catch { /* the script environment may not be ready during load; resolvePending checks per element later */ }
    }
  };
  browser.listeners.add(onEvent);
  page.dispose = async () => { browser.listeners.delete(onEvent); await browser.send("Target.closeTarget", { targetId }).catch(() => {}); };
  for (const m of ["Page.enable", "Runtime.enable", "Animation.enable", "DOM.enable"]) await send(m);
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: width < 600 });
  if (reduced) await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await send("Page.addScriptToEvaluateOnNewDocument", { source: LOAF_OBSERVER });
  await send("Page.addScriptToEvaluateOnNewDocument", { source: RAF_CLOCK });
  return page;
}

async function navigate(page, url) {
  page.loaded = false;
  await page.send("Page.navigate", { url });
  for (let i = 0; i < 150 && !page.loaded; i++) await sleep(100);
  if (!page.loaded) throw new Error(`page did not finish loading within 15 seconds: ${url}`);
}

// Captures the whole viewport continuously (the screencast API crops under an emulated viewport) until stopRecording.
function startRecording(page, clip = null) {
  page.frames = [];
  const state = { on: true };
  state.done = (async () => {
    while (state.on) {
      try {
        const { data } = await withTimeout(page.send("Page.captureScreenshot", { format: "jpeg", quality: 60, ...(clip ? { clip, captureBeyondViewport: false } : {}) }), 2000, "screenshot");
        page.frames.push({ data, t: Date.now() / 1000 });
      } catch { await sleep(30); }
      if (page.frames.length > 400) break;
    }
  })();
  page.recording = state;
}

async function stopRecording(page) {
  if (!page.recording) return;
  page.recording.on = false;
  await Promise.race([page.recording.done, sleep(3000)]);
  page.recording = null;
}

async function evaluate(page, fn, ...args) {
  const { result, exceptionDetails } = await page.send("Runtime.evaluate", { expression: `(${fn.toString()})(...${JSON.stringify(args)})`, returnByValue: true, awaitPromise: true });
  if (exceptionDetails) throw new Error(exceptionDetails.exception?.description || exceptionDetails.text);
  return result.value;
}

// Waits until no finite animation is running on the page (infinite loops excluded), at most maxMs.
async function settle(page, maxMs = 3000, quietMs = 250) {
  const start = Date.now();
  let quietSince = null;
  while (Date.now() - start < maxMs) {
    const running = await evaluate(page, () => document.getAnimations().filter((a) => a.playState === "running" && a.effect?.getTiming().iterations !== Infinity).length);
    if (running === 0) { quietSince ??= Date.now(); if (Date.now() - quietSince >= quietMs) return; } else quietSince = null;
    await sleep(50);
  }
}

// Animations not resolvable during load are checked per element once the page is stable: target, size, and properties read from @keyframes.
async function resolvePending(page) {
  await page.send("DOM.getDocument", { depth: 0 }).catch(() => {});
  for (const record of page.animations) {
    if (record.target || !record.backendNodeId || record.resolveTried) continue;
    record.resolveTried = true;
    try {
      const { object } = await page.send("DOM.resolveNode", { backendNodeId: record.backendNodeId });
      const { result } = await page.send("Runtime.callFunctionOn", { objectId: object.objectId, returnByValue: true, functionDeclaration: DESCRIBE_NODE, arguments: [{ value: record.name }, { value: record.type }] });
      Object.assign(record, result.value || {});
    } catch { /* element already removed */ }
  }
}

// ---------- In-page functions ----------

const DESCRIBE_NODE = `function (name, type) {
  const el = this.nodeType === 1 ? this : this.parentElement;
  if (!el) return {};
  const r = el.getBoundingClientRect();
  const label = el.tagName.toLowerCase() + (el.id ? '#' + el.id : '') + [...el.classList].slice(0, 2).map(c => '.' + c).join('');
  const text = (el.innerText || el.getAttribute('aria-label') || '').trim().replace(/\\s+/g, ' ').slice(0, 24);
  const props = new Set();
  let minScale = null;
  if (type === 'CSSTransition') props.add(name);
  else {
    const visit = (rules) => { for (const rule of rules) {
      if (rule.type === CSSRule.KEYFRAMES_RULE && rule.name === name) for (const k of rule.cssRules) for (let i = 0; i < k.style.length; i++) {
        const prop = k.style[i]; props.add(prop);
        const v = k.style.getPropertyValue(prop);
        const found = [];
        for (const m of v.matchAll(/scale(3d)?\\(\\s*([\\d.]+)\\s*(?:,\\s*([\\d.]+))?/g)) found.push(Math.max(+m[2], m[3] === undefined ? +m[2] : +m[3]));
        if (prop === 'scale' && v !== 'none') { const n = v.split(/\\s+/).map(Number).filter(x => !isNaN(x)); if (n.length) found.push(n.length === 1 ? n[0] : Math.max(n[0], n[1])); }
        for (const n of found) minScale = minScale === null ? n : Math.min(minScale, n);
      } else if (rule.cssRules) visit(rule.cssRules);
    } };
    for (const sheet of document.styleSheets) { try { visit(sheet.cssRules); } catch {} }
  }
  const w = el.offsetWidth || r.width, h = el.offsetHeight || r.height;
  return { target: label + (text ? ' “' + text + '”' : ''), props: [...props], minScale, area: (w * h) / (innerWidth * innerHeight), top: r.top + scrollY };
}`;

const DESCRIBE_ANIMATION = `function () {
  const effect = this.effect, el = effect && effect.target;
  if (!el || !el.getBoundingClientRect) return {};
  const r = el.getBoundingClientRect();
  const name = el.tagName.toLowerCase() + (el.id ? '#' + el.id : '') + [...el.classList].slice(0, 2).map(c => '.' + c).join('');
  const text = (el.innerText || el.getAttribute('aria-label') || '').trim().replace(/\\s+/g, ' ').slice(0, 24);
  const frames = effect.getKeyframes ? effect.getKeyframes() : [];
  const props = new Set();
  let minScale = null;
  for (const f of frames) for (const [k, v] of Object.entries(f)) {
    if (['offset', 'easing', 'composite', 'computedOffset'].includes(k)) continue;
    props.add(k);
    const s = String(v);
    const scales = [];
    for (const m of s.matchAll(/scale(3d)?\\(\\s*([\\d.]+)\\s*(?:,\\s*([\\d.]+))?/g)) scales.push(Math.max(+m[2], m[3] === undefined ? +m[2] : +m[3]));
    for (const m of s.matchAll(/matrix\\(\\s*(-?[\\d.e-]+)\\s*,\\s*(-?[\\d.e-]+)\\s*,\\s*(-?[\\d.e-]+)\\s*,\\s*(-?[\\d.e-]+)/g)) scales.push(Math.max(Math.hypot(+m[1], +m[2]), Math.hypot(+m[3], +m[4])));
    if (k === 'scale' && s !== 'none') { const v = s.split(/\\s+/).map(Number).filter(n => !isNaN(n)); if (v.length) scales.push(v.length === 1 ? v[0] : Math.max(v[0], v[1])); }
    for (const n of scales) minScale = minScale === null ? n : Math.min(minScale, n);
  }
  if (this.transitionProperty) props.add(this.transitionProperty);
  const w = el.offsetWidth || r.width, h = el.offsetHeight || r.height;
  return { target: name + (text ? ' “' + text + '”' : ''), props: [...props], minScale, area: (w * h) / (innerWidth * innerHeight), top: r.top + scrollY };
}`;

const LOAF_OBSERVER = `(() => { window.__longFrames = []; try { new PerformanceObserver(l => { for (const e of l.getEntries()) window.__longFrames.push(Math.round(e.duration)); }).observe({ type: 'long-animation-frame', buffered: true }); } catch {} })();`;

// Static scan: reads every accessible style rule on the page.
function auditStyles() {
  // Counts as "scaling from 0" only when both directions shrink a lot; horizontal progress bars stretching one direction do not count.
  const effectiveScales = (transform, scaleProp) => {
    const out = [];
    for (const m of transform.matchAll(/scale(3d)?\(\s*([\d.]+)\s*(?:,\s*([\d.]+))?/g)) out.push(Math.max(+m[2], m[3] === undefined ? +m[2] : +m[3]));
    for (const m of transform.matchAll(/matrix\(\s*(-?[\d.e-]+)\s*,\s*(-?[\d.e-]+)\s*,\s*(-?[\d.e-]+)\s*,\s*(-?[\d.e-]+)/g)) out.push(Math.max(Math.hypot(+m[1], +m[2]), Math.hypot(+m[3], +m[4])));
    if (scaleProp && scaleProp !== "none") { const v = scaleProp.split(/\s+/).map(Number).filter((n) => !isNaN(n)); if (v.length) out.push(v.length === 1 ? v[0] : Math.max(v[0], v[1])); }
    return out;
  };
  const out = { transitionAll: [], longTransitions: [], defaultEase: [], scaleFromZero: [], bigHover: [], infinite: [], layoutTransitions: [], reducedMotionRules: 0, unreadableSheets: 0 };
  const seconds = (v) => v.split(",").map((s) => (s.trim().endsWith("ms") ? parseFloat(s) : parseFloat(s) * 1000) || 0);
  const keyframes = {};
  const walk = (rules, inReduced) => {
    for (const rule of rules) {
      if (rule.type === CSSRule.MEDIA_RULE) { const rm = /prefers-reduced-motion/.test(rule.conditionText || rule.media.mediaText); if (rm) out.reducedMotionRules++; walk(rule.cssRules, inReduced || rm); continue; }
      if (rule.cssRules && rule.type !== CSSRule.KEYFRAMES_RULE && rule.type !== CSSRule.STYLE_RULE) { walk(rule.cssRules, inReduced); continue; }
      if (rule.type === CSSRule.KEYFRAMES_RULE) {
        const scales = [];
        for (const k of rule.cssRules) scales.push(...effectiveScales(k.style.transform || "", k.style.scale || ""));
        keyframes[rule.name] = scales.length ? Math.min(...scales) : null;
        if (scales.length && Math.min(...scales) < 0.5) out.scaleFromZero.push("@keyframes " + rule.name);
        continue;
      }
      if (rule.type !== CSSRule.STYLE_RULE || inReduced) { if (rule.cssRules) walk(rule.cssRules, inReduced); continue; }
      const s = rule.style, sel = rule.selectorText;
      const props = (s.transitionProperty || "").split(",").map((p) => p.trim()).filter(Boolean);
      if (s.transition && /(^|[\s,])all([\s,]|$)/.test(s.transition) || props.includes("all")) out.transitionAll.push(sel);
      const durations = seconds(s.transitionDuration || "");
      if (durations.some((d) => d > 600)) out.longTransitions.push(`${sel} (${Math.max(...durations)}ms)`);
      const timing = s.transitionTimingFunction || "";
      if (durations.some((d) => d > 0) && (/(^|,\s*)(ease|linear)(\s*,|$)/.test(timing) || (!timing && s.transition))) {
        if (props.some((p) => /transform|translate|scale|all/.test(p)) || /transform|all/.test(s.transition || "")) out.defaultEase.push(sel);
      }
      if (props.some((p) => /^(width|height|top|left|margin|padding)/.test(p))) out.layoutTransitions.push(sel);
      if (/:hover/.test(sel)) {
        const t = (s.transform || "") + " " + (s.translate || "") + " " + (s.scale || "");
        const moves = [...t.matchAll(/translate(?:Y|X|3d)?\(\s*(-?[\d.]+)px(?:\s*,\s*(-?[\d.]+)px)?/g)].flatMap((m) => [Math.abs(+m[1]), Math.abs(+(m[2] || 0))]);
        if (s.translate) moves.push(...s.translate.split(/\s+/).map((v) => Math.abs(parseFloat(v)) || 0));
        const scales = [...t.matchAll(/scale\(\s*([\d.]+)/g)].map((m) => +m[1]);
        if (s.scale) scales.push(...s.scale.split(/\s+/).map(Number).filter((n) => !isNaN(n)));
        if (moves.some((m) => m > 6) || scales.some((n) => n > 1.05)) out.bigHover.push(sel);
      }
      if (/infinite/.test(s.animationIterationCount || "") || /infinite/.test(s.animation || "")) out.infinite.push(sel);
    }
  };
  for (const sheet of document.styleSheets) { try { walk(sheet.cssRules, false); } catch { out.unreadableSheets++; } }
  return out;
}

// ---------- Check flow ----------

function parseAction(raw) {
  const i = raw.indexOf(":");
  const type = i < 0 ? raw : raw.slice(0, i), arg = i < 0 ? "" : raw.slice(i + 1);
  if (!["click", "hover", "unhover", "spam", "key", "scroll", "wait"].includes(type)) throw new Error(`unknown action: ${raw}`);
  return { raw, type, arg };
}

async function center(page, selector) {
  const box = await evaluate(page, (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    el.scrollIntoView({ block: "center", inline: "center" });
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  }, selector);
  if (!box) throw new Error(`element not found: ${selector}`);
  return box;
}

const mouse = (page, type, x, y, extra = {}) => page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, ...extra });

function snapshotStyle(selector) {
  const el = document.querySelector(selector);
  if (!el) return "";
  const pick = (e) => { const s = getComputedStyle(e); return [s.transform, s.scale, s.translate, s.backgroundColor, s.boxShadow, s.opacity, s.filter, s.color, s.borderColor].join("|"); };
  return [el, ...el.querySelectorAll("*")].slice(0, 20).map(pick).join("§");
}

async function runAction(page, action, ctx) {
  const result = { action: action.raw, animations: [], notes: [], sheet: null };
  const before = page.animations.length;
  if (action.type === "wait") { await sleep(Number(action.arg) || 500); return result; }
  if (action.type === "scroll") { await evaluate(page, (y) => scrollTo(0, y), Number(action.arg) || 0); await settle(page); result.animations = page.animations.slice(before); return result; }

  if (action.type === "spam") {
    const { x, y } = await center(page, action.arg);
    for (let i = 0; i < 5; i++) { await mouse(page, "mousePressed", x, y); await mouse(page, "mouseReleased", x, y); await sleep(40); }
    await settle(page);
    await resolvePending(page);
    result.animations = page.animations.slice(before);
    const restarts = {};
    for (const a of result.animations) if (a.type === "CSSAnimation" && a.target) restarts[a.target] = (restarts[a.target] || 0) + 1;
    result.restarted = Object.entries(restarts).filter(([, n]) => n >= 3).map(([t]) => t);
    return result;
  }

  // Other actions record frame sheets: slow all animations, start recording, perform the action, wait for animations to end.
  let pressFeedback = null;
  await page.send("Animation.setPlaybackRate", { playbackRate: 1 / ctx.slow });
  startRecording(page);
  await sleep(120);
  const t0 = Date.now() / 1000;
  if (action.type === "hover" || action.type === "click") {
    const { x, y } = await center(page, action.arg);
    await mouse(page, "mouseMoved", x, y);
    if (action.type === "click") {
      const baseline = await evaluate(page, snapshotStyle, action.arg);
      const startCount = page.animations.length;
      await mouse(page, "mousePressed", x, y);
      await sleep(15 * ctx.slow); // equals holding about 15ms at normal speed
      const pressed = await evaluate(page, snapshotStyle, action.arg);
      pressFeedback = pressed !== baseline || page.animations.length > startCount;
      await sleep(60 * ctx.slow);
      await mouse(page, "mouseReleased", x, y);
    }
  } else if (action.type === "unhover") {
    await mouse(page, "mouseMoved", 1, 1);
  } else if (action.type === "key") {
    await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: action.arg, code: action.arg });
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: action.arg, code: action.arg });
  }
  await sleep(150);
  await settle(page, 1500 * ctx.slow, 300);
  await sleep(200);
  await stopRecording(page);
  await page.send("Animation.setPlaybackRate", { playbackRate: 1 });
  await resolvePending(page);
  result.animations = page.animations.slice(before);
  result.pressFeedback = pressFeedback;
  result.sheet = ctx.noSheet ? null : await writeSheet(ctx, page.frames, t0, action.raw);
  return result;
}

// Stitches frame screenshots into one image: times are ms at normal speed.
async function writeSheet(ctx, frames, t0, label, slow = ctx.slow, { caption = null, max = 12, keepAll = false } = {}) {
  if (!frames.length) return null;
  const pick = [];
  const unique = keepAll ? frames : frames.filter((f, i) => i === 0 || f.data !== frames[i - 1].data);
  const n = Math.min(max, unique.length);
  for (let i = 0; i < n; i++) pick.push(unique[Math.round((i * (unique.length - 1)) / Math.max(1, n - 1))]);
  const cells = pick.map((f) => `<figure><img src="data:image/jpeg;base64,${f.data}"><figcaption>${caption ? caption(f) : `${Math.max(0, Math.round(((f.t - t0) * 1000) / slow))}ms`}</figcaption></figure>`).join("");
  const html = `<!doctype html><meta charset="utf-8"><style>body{margin:0;padding:16px;background:#f2f2ef;font:13px -apple-system,sans-serif;color:#333}h1{font-size:14px;margin:0 0 12px}div{display:grid;grid-template-columns:repeat(4,1fr);gap:10px}figure{margin:0;background:#fff;border:1px solid #ddd}img{display:block;width:100%}figcaption{padding:4px 8px}</style><h1>${label.replace(/</g, "&lt;")} · ${n} frames${caption ? "" : " (times in ms at normal speed)"}</h1><div>${cells}</div>`;
  const sheetPage = await openPage(ctx.browser, { width: 1200, height: 800 });
  try {
    await sheetPage.send("Page.navigate", { url: "about:blank" });
    await sleep(100);
    await evaluate(sheetPage, (h) => { document.open(); document.write(h); document.close(); }, html);
    await evaluate(sheetPage, () => Promise.all([...document.images].map((img) => img.decode().catch(() => {}))));
    const height = await evaluate(sheetPage, () => document.documentElement.scrollHeight);
    await sheetPage.send("Emulation.setDeviceMetricsOverride", { width: 1200, height, deviceScaleFactor: 1, mobile: false });
    const { data } = await sheetPage.send("Page.captureScreenshot", { format: "png" });
    const file = join(ctx.out, `${String(++ctx.sheetIndex).padStart(2, "0")}-${label.replace(/[^\w-]+/g, "_").slice(0, 40)}.png`);
    writeFileSync(file, Buffer.from(data, "base64"));
    return file;
  } finally { await sheetPage.dispose(); }
}


// ---------- Audit: find components that need motion and check them in depth ----------

// Finds candidates in the page: overlay triggers, tabs, accordions, first-screen primary buttons. Returns usable unique selectors.
function discoverComponents() {
  const visible = (el) => { const s = getComputedStyle(el); const r = el.getBoundingClientRect(); return s.display !== "none" && s.visibility !== "hidden" && r.width > 4 && r.height > 4; };
  const sel = (el) => {
    if (el.id && document.querySelectorAll(`#${CSS.escape(el.id)}`).length === 1) return `#${CSS.escape(el.id)}`;
    const parts = [];
    for (let n = el; n && n !== document.body && parts.length < 6; n = n.parentElement) {
      let part = n.tagName.toLowerCase();
      const same = n.parentElement ? [...n.parentElement.children].filter((c) => c.tagName === n.tagName) : [];
      if (same.length > 1) part += `:nth-of-type(${same.indexOf(n) + 1})`;
      parts.unshift(part);
      // With an ancestor id, start from the id; without a unique match up to body, use the full path. The selector must point back to exactly this element.
      const anchor = n.parentElement && n.parentElement !== document.body && n.parentElement.id ? `#${CSS.escape(n.parentElement.id)} > ` : n.parentElement === document.body ? "body > " : "";
      const candidate = anchor + parts.join(" > ");
      const hits = anchor ? document.querySelectorAll(candidate) : [];
      if (anchor && hits.length === 1 && hits[0] === el) return candidate;
    }
    const full = "body > " + parts.join(" > ");
    return document.querySelector(full) === el ? full : null;
  };
  const label = (el) => (el.getAttribute("aria-label") || el.innerText || el.title || "").trim().replace(/\s+/g, " ").slice(0, 20);
  const OPEN_WORDS = /(menu|more|open|share|filter|settings|options|select|edit|delete|new|create|sign|login|⋯|…|\.\.\.)/i;
  // Buttons like log out leave the current state so later components cannot be tested; skip them in the audit
  const LEAVE_WORDS = /(log ?out|sign ?out)/i;
  const clickables = [...document.querySelectorAll("button, [role=button], a[href^='#'], summary, [aria-haspopup], [aria-expanded], [aria-controls], [popovertarget], [commandfor], [data-bs-toggle], [data-toggle]")].filter(visible);
  const overlays = [], seen = new Set();
  for (const el of clickables) {
    if (el.closest("[role=tablist]") || el.tagName === "SUMMARY") continue;
    const hinted = el.hasAttribute("aria-haspopup") || el.hasAttribute("aria-controls") || el.hasAttribute("popovertarget") || el.hasAttribute("commandfor") || el.hasAttribute("data-bs-toggle") || el.hasAttribute("data-toggle") || (el.getAttribute("aria-expanded") !== null);
    if (LEAVE_WORDS.test(label(el))) continue;
    if (!hinted && !OPEN_WORDS.test(label(el))) continue;
    const s = sel(el); if (!s || seen.has(s)) continue; seen.add(s);
    overlays.push({ selector: s, label: label(el) });
  }
  const tabs = [...document.querySelectorAll("[role=tablist]")].filter(visible).map((list) => {
    const items = [...list.querySelectorAll("[role=tab]")].filter(visible);
    const target = items.find((t) => t.getAttribute("aria-selected") !== "true") || items[1];
    const s = target && sel(target);
    return s ? { selector: s, label: label(target) } : null;
  }).filter(Boolean);
  const accordions = [...document.querySelectorAll("details > summary, [aria-expanded][aria-controls]")].filter(visible)
    .filter((el) => el.tagName === "SUMMARY" || !el.hasAttribute("aria-haspopup")).slice(0, 4).map((el) => ({ selector: sel(el), label: label(el) })).filter((x) => x.selector);
  const accSet = new Set(accordions.map((a) => a.selector));
  const buttons = [...document.querySelectorAll("button, [role=button], a.button, a.btn, a[class*=button], a[class*=btn]")].filter(visible)
    .filter((el) => { const r = el.getBoundingClientRect(); return r.top < innerHeight && r.bottom > 0 && r.width >= 60; }).slice(0, 6).map((el) => ({ selector: sel(el), label: label(el) })).filter((x) => x.selector);
  return { overlays: overlays.filter((o) => !accSet.has(o.selector)).slice(0, 12), tabs: tabs.slice(0, 4), accordions, buttons };
}

// Marks the currently visible "overlay-like things" in the page, then after opening looks for the new one.
const OVERLAY_SCRIPT = String.raw`(() => {
  const OV = 'dialog, [role=dialog], [role=alertdialog], [role=menu], [role=listbox], [role=tooltip], [popover], [aria-modal=true], [class*=modal], [class*=Modal], [class*=drawer], [class*=Drawer], [class*=sheet], [class*=Sheet], [class*=popover], [class*=Popover], [class*=dropdown], [class*=Dropdown], [class*=menu], [class*=Menu], [class*=dialog], [class*=Dialog], [class*=toast], [class*=Toast]';
  const visible = (el) => { const s = getComputedStyle(el); const r = el.getBoundingClientRect(); return s.display !== 'none' && s.visibility !== 'hidden' && Number(s.opacity) > 0.02 && r.width > 8 && r.height > 8; };
  const floating = (el) => { const s = getComputedStyle(el); const r = el.getBoundingClientRect(); return (s.position === 'fixed' || s.position === 'absolute') && r.width * r.height > innerWidth * innerHeight * 0.01; };
  // Overlays float over the current view: ones more than one screen away from the viewport do not count (autoplaying demos elsewhere, layers in scroll narratives); one screen of margin is left for drawers and bottom sheets sliding in from off screen.
  const near = (el) => { const r = el.getBoundingClientRect(); return r.bottom > -innerHeight && r.top < innerHeight * 2 && r.right > -innerWidth && r.left < innerWidth * 2; };
  const candidates = () => [...new Set([...document.querySelectorAll(OV), ...[...document.body.querySelectorAll('*')].filter(floating)])];
  const fresh = () => candidates().filter((el) => !el.dataset.mcSeen && !el.dataset.mcNoise && near(el) && (visible(el) || el.getAnimations().length));
  // Visual signature: overall opacity (with ancestors), screen rect, clip and filter. Enter/exit done by script each frame does not reach the browser animation API, so this is the evidence.
  const sig = (el) => {
    if (!el.isConnected) return 'gone';
    let o = 1;
    for (let n = el; n && n.nodeType === 1; n = n.parentElement) { const s = getComputedStyle(n); if (s.display === 'none' || s.visibility === 'hidden') return 'hidden'; o *= Number(s.opacity); }
    const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return [o.toFixed(2), r.left.toFixed(1), r.top.toFixed(1), r.width.toFixed(1), r.height.toFixed(1), s.clipPath, s.filter].join('|');
  };
  let watching = null;
  return { mark() { for (const el of candidates()) if (visible(el)) el.dataset.mcSeen = '1'; },
    // A layer that appears without any action is the page autoplaying, not an overlay this click opened
    noise() { for (const el of fresh()) el.dataset.mcNoise = '1'; },
    find() {
      const f = fresh();
      const top = f.filter((el) => !f.some((o) => o !== el && o.contains(el)));
      top.sort((a, b) => (b.matches('dialog,[role=dialog],[role=alertdialog],[aria-modal=true],[role=menu],[role=listbox]') - a.matches('dialog,[role=dialog],[role=alertdialog],[aria-modal=true],[role=menu],[role=listbox]')) || (b.getBoundingClientRect().width * b.getBoundingClientRect().height - a.getBoundingClientRect().width * a.getBoundingClientRect().height));
      return top;
    },
    // Per-frame record of the elements getEls() gives: how many times the visual signature changed, and the time from the first change to the last
    watch(getEls, ms = 1500) {
      if (watching) watching.on = false;
      const stats = new Map(), state = { stats, on: true }, t0 = performance.now();
      let scanned = -1e9;
      watching = state;
      const tick = () => {
        if (!state.on) return;
        const now = performance.now();
        if (now - scanned > (stats.size ? 100 : 30)) { scanned = now; for (const el of getEls()) if (el && !stats.has(el) && stats.size < 8) stats.set(el, { last: null, changes: 0, from: 0, to: 0 }); }
        for (const [el, st] of stats) { const g = sig(el); if (st.last === null) st.last = g; else if (g !== st.last) { st.last = g; if (!st.changes) st.from = now; st.changes++; st.to = now; } }
        if (now - t0 < ms) requestAnimationFrame(tick); else state.on = false;
      };
      requestAnimationFrame(tick);
    },
    // Among ov itself, elements inside it or recorded elements wrapping it, the one that changed most; when ov is empty, the most changed of all records
    motionOf(ov) {
      if (!watching) return null;
      let best = null;
      for (const [el, st] of watching.stats) {
        if (ov && !(el === ov || ov.contains(el) || el.contains(ov))) continue;
        const m = { changes: st.changes, ms: st.changes ? Math.round(st.to - st.from) + 16 : 0 };
        if (!best || m.changes > best.changes) best = m;
      }
      return best;
    } };
})()`;

// Counts as a script-driven per-frame animation only when the visual signature changed at least 3 times in a row over more than 40ms; a one-step show or hide changes only once
const scripted = (m) => !!(m && m.changes >= 3 && m.ms >= 40);

function overlayInfo(triggerSel, phase) {
  const api = window.__mcOverlay;
  const trigger = document.querySelector(triggerSel);
  let ov = document.querySelector("[data-mc-overlay]");
  if (!ov && phase === "open") { const found = api.find(); ov = found[0] || null; if (ov) ov.dataset.mcOverlay = "1"; }
  if (!ov) return null;
  const anims = document.getAnimations().filter((a) => a.effect && a.effect.target && (a.effect.target === ov || ov.contains(a.effect.target) || a.effect.target.contains?.(ov) === false && getComputedStyle(a.effect.target).position === "fixed" && a.effect.target.getBoundingClientRect().width >= innerWidth * 0.9));
  const scales = [];
  for (const a of anims) for (const f of a.effect.getKeyframes()) {
    const t = `${f.transform || ""} ${f.scale || ""}`;
    for (const m of t.matchAll(/scale(3d)?\(\s*([\d.]+)\s*(?:,\s*([\d.]+))?/g)) scales.push(Math.max(+m[2], m[3] === undefined ? +m[2] : +m[3]));
    if (f.scale && f.scale !== "none") { const v = String(f.scale).split(/\s+/).map(Number).filter((n) => !isNaN(n)); if (v.length) scales.push(v.length === 1 ? v[0] : Math.max(v[0], v[1])); }
  }
  const timings = anims.map((a) => { const t = a.effect.getTiming(); return (Number(t.delay) || 0) + (Number(t.duration) || 0); }).filter((d) => d > 0);
  const r = ov.getBoundingClientRect(), tr = trigger?.getBoundingClientRect();
  const s = getComputedStyle(ov);
  const modal = ov.matches("dialog:modal, [aria-modal=true], [role=dialog], [role=alertdialog], [class*=modal], [class*=Modal], [class*=drawer], [class*=Drawer], [class*=sheet], [class*=Sheet]") || r.width * r.height > innerWidth * innerHeight * 0.25;
  const gap = tr ? Math.max(0, Math.max(r.left - tr.right, tr.left - r.right, 0) + Math.max(r.top - tr.bottom, tr.top - r.bottom, 0)) : null;
  const visibleNow = s.display !== "none" && s.visibility !== "hidden" && Number(s.opacity) > 0.02 && r.width > 8 && r.height > 8 && ov.isConnected;
  const root = document.scrollingElement;
  const locked = ["hidden", "clip"].includes(getComputedStyle(document.body).overflowY) || ["hidden", "clip"].includes(getComputedStyle(document.documentElement).overflowY) || !!document.querySelector("dialog:modal");
  const name = ov.tagName.toLowerCase() + (ov.id ? "#" + ov.id : "") + [...ov.classList].slice(0, 2).map((c) => "." + c).join("") + (ov.getAttribute("role") ? `[role=${ov.getAttribute("role")}]` : "");
  return { name, modal, gap: gap === null ? null : Math.round(gap), animations: anims.length, maxMs: Math.round(Math.max(0, ...timings)), minScale: scales.length ? Math.min(...scales) : null,
    focusInside: ov.contains(document.activeElement), focusOnTrigger: document.activeElement === trigger, visible: visibleNow, locked, scrollable: root.scrollHeight > innerHeight + 10, js: api.motionOf(ov) };
}

async function auditOverlay(page, ctx, comp) {
  const result = { kind: "overlay", ...comp, found: false };
  await evaluate(page, (script) => { window.__mcOverlay = eval(script); document.querySelectorAll("[data-mc-overlay],[data-mc-seen]").forEach((el) => { delete el.dataset.mcOverlay; delete el.dataset.mcSeen; }); window.__mcOverlay.mark(); }, OVERLAY_SCRIPT);
  let point;
  try { point = await center(page, comp.selector); } catch { return { ...result, error: "trigger not found" }; }
  // Wait briefly without acting first: a layer that appears in this window is the page autoplaying and is later not treated as the overlay this click opened
  await sleep(30 * ctx.slow);
  await evaluate(page, () => { window.__mcOverlay.noise(); window.__mcOverlay.mark(); window.__mcOverlay.watch(() => window.__mcOverlay.find()); });
  await page.send("Animation.setPlaybackRate", { playbackRate: 1 / ctx.slow });
  const t0 = Date.now() / 1000;
  startRecording(page);
  await mouse(page, "mouseMoved", point.x, point.y);
  await mouse(page, "mousePressed", point.x, point.y);
  await mouse(page, "mouseReleased", point.x, point.y);
  await sleep(30 * ctx.slow);
  const open = await evaluate(page, overlayInfo, comp.selector, "open");
  await settle(page, 1500 * ctx.slow, 300);
  await stopRecording(page);
  if (!open) { await page.send("Animation.setPlaybackRate", { playbackRate: 1 }); return result; }
  result.found = true;
  result.open = open;
  result.sheetOpen = await writeSheet(ctx, page.frames, t0, `audit open ${comp.label || comp.selector}`);
  const settled = await evaluate(page, overlayInfo, comp.selector, "settled");
  if (settled?.js && (!open.js || settled.js.changes > open.js.changes)) open.js = settled.js;
  result.locked = settled?.locked ?? null;
  result.focusInside = settled?.focusInside ?? null;
  // Close: press Esc first, otherwise click the blank top-left corner of the page
  const t1 = Date.now() / 1000;
  startRecording(page);
  await evaluate(page, () => window.__mcOverlay.watch(() => [document.querySelector("[data-mc-overlay]")]));
  await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await sleep(30 * ctx.slow);
  let close = await evaluate(page, overlayInfo, comp.selector, "close");
  await settle(page, 1200 * ctx.slow, 300);
  let after = await evaluate(page, overlayInfo, comp.selector, "after");
  result.escCloses = !after || !after.visible;
  if (!result.escCloses) {
    await evaluate(page, () => window.__mcOverlay.watch(() => [document.querySelector("[data-mc-overlay]")]));
    await mouse(page, "mousePressed", 6, 6); await mouse(page, "mouseReleased", 6, 6);
    await sleep(30 * ctx.slow);
    close = await evaluate(page, overlayInfo, comp.selector, "close");
    await settle(page, 1200 * ctx.slow, 300);
    after = await evaluate(page, overlayInfo, comp.selector, "after");
  }
  await stopRecording(page);
  await page.send("Animation.setPlaybackRate", { playbackRate: 1 });
  result.closed = !after || !after.visible;
  result.close = close;
  // After closing the node may be removed already; take exit evidence from the recorded elements
  const closeJs = await evaluate(page, () => window.__mcOverlay.motionOf(null));
  if (result.close && closeJs) result.close.js = closeJs;
  else if (closeJs) result.closeJs = closeJs;
  result.focusReturned = after?.focusOnTrigger ?? (await evaluate(page, (sel) => document.activeElement === document.querySelector(sel), comp.selector));
  result.sheetClose = await writeSheet(ctx, page.frames, t1, `audit close ${comp.label || comp.selector}`);
  // Rapid open/close: close within 60ms of opening; it must not get stuck midway
  if (result.closed) {
    await mouse(page, "mousePressed", point.x, point.y); await mouse(page, "mouseReleased", point.x, point.y);
    await sleep(60);
    await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    if (!result.escCloses) { await mouse(page, "mousePressed", 6, 6); await mouse(page, "mouseReleased", 6, 6); }
    await settle(page, 2000, 250);
    const final = await evaluate(page, overlayInfo, comp.selector, "after");
    result.rapidStuck = !!(final && final.visible);
    if (result.rapidStuck) { await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 }); await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 }); await sleep(600); }
  }
  for (const s of [result.sheetOpen, result.sheetClose]) if (s) ctx.sheets.push(s);
  return result;
}

async function auditToggle(page, ctx, comp, kind) {
  const before = page.animations.length;
  const res = await runAction(page, parseAction(`click:${comp.selector}`), ctx);
  if (res.sheet) ctx.sheets.push(res.sheet);
  return { kind, ...comp, animations: res.animations.length, endMs: finiteEnd(res.animations), pressFeedback: res.pressFeedback, layout: layoutOf(page.animations.slice(before)) };
}

async function auditPress(page, comp) {
  const { x, y } = await center(page, comp.selector);
  const baseline = await evaluate(page, snapshotStyle, comp.selector);
  await mouse(page, "mouseMoved", x, y);
  await mouse(page, "mousePressed", x, y);
  await sleep(120);
  const pressed = await evaluate(page, snapshotStyle, comp.selector);
  await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 2, y: 2, button: "left", clickCount: 1 });
  await sleep(200);
  return { kind: "button", ...comp, pressFeedback: pressed !== baseline };
}

async function runAudit(page, ctx, reducedPage) {
  const found = await evaluate(page, discoverComponents);
  const items = [], skipped = [];
  // Earlier actions may have changed the page (navigation, re-render, removed elements); when one item cannot be tested, record it and go on with the rest
  const attempt = async (comp, run) => {
    try { return await run(); } catch (error) { skipped.push({ ...comp, reason: String(error?.message || error).slice(0, 120) }); return null; }
  };
  for (const comp of found.overlays) {
    const r = await attempt(comp, () => auditOverlay(page, ctx, comp));
    if (r?.error) skipped.push({ ...comp, reason: r.error });
    else if (r?.found) items.push(r);
  }
  for (const comp of found.tabs) { const r = await attempt(comp, () => auditToggle(page, ctx, comp, "tabs")); if (r) items.push(r); }
  for (const comp of found.accordions) { const r = await attempt(comp, () => auditToggle(page, ctx, comp, "accordion")); if (r) items.push(r); }
  for (const comp of found.buttons) { try { items.push(await auditPress(page, comp)); } catch { /* element not clickable */ } }
  return { discovered: { overlays: found.overlays.length, tabs: found.tabs.length, accordions: found.accordions.length, buttons: found.buttons.length }, items, skipped };
}

function draftPlan(audit) {
  const items = audit.items.map((it) => ({
    name: `${{ overlay: it.open?.modal ? "dialog/drawer" : "popover", tabs: "tabs", accordion: "accordion", button: "button" }[it.kind]}: ${it.label || it.selector}`,
    trigger: `click:${it.selector}`,
    purpose: it.kind === "button" ? "feedback" : "origin",
    feel: it.kind === "button" || it.kind === "tabs" ? "snap" : "glide",
  }));
  return { note: "Draft generated by motion_check --audit: delete items you do not need, add other places in the page that need motion, then accept with --plan.", items };
}

// ---------- Timeline and scroll recording ----------

const distinct = (frames) => new Set(frames.map((f) => f.data)).size;

async function rectClip(page, selector) {
  const r = await evaluate(page, (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    el.scrollIntoView({ block: "center" });
    const b = el.getBoundingClientRect();
    // Screenshot clip areas use page coordinates, so add the current scroll offset
    return { x: Math.max(0, b.left) + scrollX, y: Math.max(0, b.top) + scrollY, width: Math.min(innerWidth, b.right) - Math.max(0, b.left), height: Math.min(innerHeight, b.bottom) - Math.max(0, b.top) };
  }, selector);
  if (!r) throw new Error(`element not found: ${selector}`);
  await sleep(300);
  return { ...r, scale: 1 };
}

// Screenshots in real time: timers, autoplay and carousels are not slowed, so nothing is slowed here.
async function timelineFilm(page, ctx, { ms, focus }) {
  const clip = focus ? await rectClip(page, focus) : null;
  const before = page.animations.length;
  const t0 = Date.now() / 1000;
  startRecording(page, clip);
  await sleep(ms);
  await stopRecording(page);
  await resolvePending(page);
  const frames = page.frames;
  const sheet = await writeSheet(ctx, frames, t0, `timeline ${focus || "full screen"}`, 1, { max: 16 });
  return { type: "timeline", target: focus || null, ms, frames: frames.length, distinct: distinct(frames), animations: page.animations.length - before, sheet };
}

// Screenshots by scroll progress: 12 frames for 0→100%, then one frame scrolled back from the bottom to 50% to confirm it can retrace.
async function scrollFilm(page, ctx, selector) {
  const span = await evaluate(page, (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    const top = el.getBoundingClientRect().top + scrollY;
    const range = el.offsetHeight - innerHeight;
    return range > 40 ? { from: top, to: top + range } : { from: top - innerHeight * 0.8, to: top + el.offsetHeight - innerHeight * 0.2 };
  }, selector);
  if (!span) throw new Error(`element not found: ${selector}`);
  const frames = [];
  const shoot = async (p, label) => {
    await evaluate(page, (y) => scrollTo(0, y), span.from + (span.to - span.from) * p);
    await sleep(700); // wait for inertia following and scroll-driven animation to settle
    const { data } = await page.send("Page.captureScreenshot", { format: "jpeg", quality: 60 });
    frames.push({ data, label });
  };
  for (let i = 0; i <= 11; i++) await shoot(i / 11, `${Math.round((i / 11) * 100)}%`);
  await shoot(0.5, "back to 50%");
  const sheet = await writeSheet(ctx, frames, 0, `scroll ${selector}`, 1, { caption: (f) => f.label, max: 13, keepAll: true });
  const forward = frames.slice(0, 12);
  return { type: "scroll", target: selector, frames: frames.length, distinct: distinct(forward), sheet };
}

async function scrollCheck(page) {
  const steps = await evaluate(page, () => ({ height: document.documentElement.scrollHeight, view: innerHeight }));
  const before = page.animations.length;
  const triggered = new Map();
  for (let y = steps.view * 0.8, i = 0; y < steps.height && i < 30; y += steps.view * 0.8, i++) {
    const mark = page.animations.length;
    await evaluate(page, (top) => scrollTo(0, top), y);
    await sleep(450);
    await resolvePending(page);
    for (const a of page.animations.slice(mark)) {
      const reveal = a.props.some((p) => p === "opacity") && a.props.some((p) => /transform|translate|scale|filter|clip/.test(p));
      const revealTransition = a.type === "CSSTransition" && /opacity|transform|translate/.test(a.name);
      if ((reveal || revealTransition) && a.target) triggered.set(a.target, i);
    }
  }
  await evaluate(page, () => scrollTo(0, 0));
  await sleep(300);
  return { revealed: [...triggered.keys()], steps: new Set(triggered.values()).size, total: page.animations.length - before };
}

// ---------- Verdicts ----------

function judge(report) {
  const issues = [];
  const add = (level, code, message, items = []) => issues.push({ level, code, message, items: items.slice(0, 6), count: items.length });
  const s = report.styles;
  const load = report.load;

  const bigZero = [...load.scaleFromZero, ...report.actions.flatMap((a) => a.animations.filter((x) => x.minScale !== null && x.minScale < 0.5 && x.area > 0.02).map((x) => `${a.action} → ${x.target || x.name}`))];
  if (bigZero.length) add("error", "scale-from-zero", "Large elements scale out from almost 0 size, which looks cheap; start around 0.95 together with opacity", bigZero);
  else if (s.scaleFromZero.length) add("warn", "scale-from-zero", "Some animations scale out from a very small size; fine for small icons, but panels and cards start around 0.95", s.scaleFromZero);
  if (report.scroll && report.scroll.revealed.length >= 4 && report.scroll.steps >= 3) add("error", "scroll-reveal-everywhere", `${report.scroll.revealed.length} sections fade in and float up one by one on scroll, the most common template motion; keep it for the one or two places that really need guidance`, report.scroll.revealed);
  if (report.reduced && report.reduced.moving.length) add("error", "reduced-motion-ignored", `With "reduce motion" on, ${report.reduced.moving.length} translate or scale animations remain; they should go straight into place, keeping only fades`, report.reduced.moving);
  if (load.totalMs > 1500) add("error", "slow-entrance", `The first-screen entrance takes ${load.totalMs}ms in total, users wait for it before they can start reading; keep it within 800ms`, load.lastTargets);
  else if (load.totalMs > 900) add("warn", "slow-entrance", `The first-screen entrance takes ${load.totalMs}ms in total, rather long; keep it within 800ms`, load.lastTargets);
  if (load.staggered > 12) add("warn", "too-many-entrances", `${load.staggered} elements enter separately on the first screen, like a slide show; let only the hero and the first layer of content enter`);
  if (report.loops.length >= 2) add("warn", "idle-loops", `${report.loops.length} animations loop forever on the first screen and distract; keep at most one, and only a meaningful one`, report.loops);
  if (s.transitionAll.length) add("warn", "transition-all", "transition: all is used, transitioning color, size and layout together, prone to jank and flicker; list only the properties that really change", s.transitionAll);
  if (s.defaultEase.length) add("warn", "default-ease", "Translate and scale use the default ease or linear, which feels floaty; switch to a spring curve (spring.mjs) or an explicit ease-out", s.defaultEase);
  if (s.bigHover.length) add("warn", "big-hover", "Hover moves more than 6px or scales beyond 1.05, which looks flimsy; lift 2–4px, scale at most 1.03", s.bigHover);
  if (s.longTransitions.length) add("warn", "long-transition", "Interface transitions exceed 600ms and feel like waiting; buttons and toggles 150–300ms, panels 250–400ms", s.longTransitions);
  const layoutAnimated = [...new Set([...load.layout, ...report.actions.flatMap((a) => a.layout)])];
  if (layoutAnimated.length) add("warn", "layout-props", "Large elements animate width/height or position properties, re-laying out every frame and dropping frames; use transform and opacity instead", layoutAnimated);
  for (const a of report.actions) {
    if (a.pressFeedback === false) add("warn", "no-press-feedback", `"${a.action}" shows no change on press; a press should respond at once, e.g. shrink to 0.97`, [a.action]);
    if (a.restarted?.length) add("warn", "not-interruptible", `"${a.action}" replays the animation from the start on every rapid click; use transitions for state switches so a new animation continues from the current position`, a.restarted);
    const slow = a.animations.filter((x) => x.iterations !== null && x.iterations !== Infinity && x.duration + x.delay > 600);
    if (slow.length) add("warn", "slow-feedback", `animations triggered by "${a.action}" exceed 600ms`, slow.map((x) => `${x.target || x.name} (${Math.round(x.duration + x.delay)}ms)`));
  }
  if (!s.reducedMotionRules && report.reduced === null && (load.count || report.actions.some((a) => a.animations.length))) add("warn", "reduced-motion-missing", "The styles have no rule for \"reduce motion\"");
  if (report.longFrames.length) add("warn", "long-frames", `${report.longFrames.length} long frames over 50ms during animation, visible jank`, report.longFrames.map((d) => `${d}ms`));
  if (report.plan) {
    const missing = report.plan.filter((p) => p.animations === 0);
    if (missing.length) add("error", "plan-missing", "These motion plan actions produced no animation", missing.map((p) => `${p.name} (${p.trigger})`));
    const slow = report.plan.filter((p) => p.animations && p.endMs > p.limitMs);
    if (slow.length) add("warn", "plan-too-slow", "These motions exceed the duration range of their chosen feel", slow.map((p) => `${p.name}: ${p.endMs}ms, limit ${p.limitMs}ms`));
    const highlights = report.plan.filter((p) => p.highlight);
    if (highlights.length > 2) add("warn", "too-many-highlights", `The plan has ${highlights.length} highlight moments; at most one or two per page`, highlights.map((p) => p.name));
    const noPress = report.plan.filter((p) => p.purpose === "feedback" && p.pressFeedback === false);
    if (noPress.length) add("warn", "no-press-feedback", "These feedback actions show no change at the moment of press", noPress.map((p) => p.name));
  }
  if (report.audit) {
    const ov = report.audit.items.filter((x) => x.kind === "overlay");
    const name = (x) => `${x.label || x.selector} (${x.open?.name || "overlay"})`;
    const noEnter = ov.filter((x) => !x.open.animations && !scripted(x.open.js));
    if (noEnter.length) add("error", "overlay-no-enter", "These dialogs, drawers or menus open with no animation, flashing in", noEnter.map(name));
    const noExit = ov.filter((x) => x.closed && (!x.close || !x.close.animations) && !scripted(x.close?.js ?? x.closeJs));
    if (noExit.length) add("error", "overlay-no-exit", "These overlays vanish on close with no exit animation (usual cause: display:none or removing the node directly)", noExit.map(name));
    const byScript = ov.filter((x) => (!x.open.animations && scripted(x.open.js)) || (x.closed && !x.close?.animations && scripted(x.close?.js ?? x.closeJs)));
    if (byScript.length) add("warn", "overlay-script-driven", "These overlays' enter/exit is driven by script each frame and does not reach the browser animation API; scale start, duration limits and \"reduce motion\" cannot be checked automatically, confirm in the frame sheets", byScript.map((x) => `${name(x)}: enter about ${x.open.js?.ms ?? 0}ms, exit about ${(x.close?.js ?? x.closeJs)?.ms ?? 0}ms`));
    const zero = ov.filter((x) => x.open.minScale !== null && x.open.minScale < 0.5);
    if (zero.length) add("error", "overlay-scale-zero", "These overlays scale out from almost 0 size", zero.map(name));
    const slowExit = ov.filter((x) => x.close?.animations && x.open.animations && x.close.maxMs > x.open.maxMs);
    if (slowExit.length) add("warn", "overlay-exit-slower", "These overlays exit slower than they enter; exit is about 60–70% of enter", slowExit.map((x) => `${name(x)}: enter ${x.open.maxMs}ms, exit ${x.close.maxMs}ms`));
    const slowEnter = ov.filter((x) => x.open.maxMs > (x.open.modal ? 500 : 300));
    if (slowEnter.length) add("warn", "overlay-slow", "These overlays enter too slowly; dialogs and drawers 250–400ms, menus and bubbles 180–250ms", slowEnter.map((x) => `${name(x)}: ${x.open.maxMs}ms`));
    const far = ov.filter((x) => !x.open.modal && x.open.gap !== null && x.open.gap > 48);
    if (far.length) add("warn", "overlay-not-anchored", "These menus or bubbles are too far from the button that triggers them; you cannot tell what opened them", far.map((x) => `${name(x)}: ${x.open.gap}px apart`));
    const noEsc = ov.filter((x) => !x.escCloses);
    if (noEsc.length) add("warn", "overlay-esc", "These overlays do not close on Esc", noEsc.map(name));
    const stuck = ov.filter((x) => x.rapidStuck);
    if (stuck.length) add("error", "overlay-rapid-stuck", "After a rapid open and close, these overlays got stuck open", stuck.map(name));
    const focus = ov.filter((x) => x.open.modal && x.closed && x.focusReturned === false);
    if (focus.length) add("warn", "overlay-focus", "After these dialogs close, focus does not return to the button that opened them", focus.map(name));
    const lock = ov.filter((x) => x.open.modal && x.open.scrollable && x.locked === false);
    if (lock.length) add("warn", "overlay-scroll-lock", "The background page still scrolls while these dialogs are open", lock.map(name));
    const tabs = report.audit.items.filter((x) => x.kind === "tabs" && !x.animations);
    if (tabs.length) add("warn", "tabs-no-motion", "These tabs switch with no transition; the selection indicator just jumps", tabs.map((x) => x.label || x.selector));
    const acc = report.audit.items.filter((x) => x.kind === "accordion" && !x.animations);
    if (acc.length) add("warn", "accordion-no-motion", "These accordions jump in height when expanding", acc.map((x) => x.label || x.selector));
    if (report.audit.skipped?.length) add("warn", "audit-skipped", "These components could not be operated during the audit (most likely an earlier action changed the page); check them separately with --action", report.audit.skipped.map((x) => `${x.label || x.selector}: ${x.reason}`));
    const btn = report.audit.items.filter((x) => x.kind === "button" && x.pressFeedback === false);
    if (btn.length) add("warn", "no-press-feedback", "These first-screen buttons show no change on press", btn.map((x) => x.label || x.selector));
  }
  if (report.reduced?.audit?.length) add("error", "overlay-reduced", "With \"reduce motion\" on, these overlays still translate or scale", report.reduced.audit);
  if (report.reduced?.plan?.length) add("error", "plan-reduced", "With \"reduce motion\" on, these plan actions still translate or scale", report.reduced.plan);
  const staticFilms = report.films.filter((f) => f.distinct < 2);
  if (staticFilms.length) add("warn", "film-static", "The picture did not change during recording: the animation may not start automatically, or never entered the viewport", staticFilms.map((f) => `${f.type === "scroll" ? "scroll" : "timeline"} ${f.target || "full screen"}`));
  if (report.errors.length) add("warn", "console-errors", "The console has errors", report.errors);
  return issues;
}

function summarizeLoad(animations) {
  const finite = animations.filter((a) => a.iterations !== Infinity && a.iterations !== null);
  const totalMs = Math.round(Math.max(0, ...finite.map((a) => a.delay + a.duration * (a.iterations || 1))));
  const sorted = [...finite].sort((a, b) => b.delay + b.duration - (a.delay + a.duration));
  return {
    count: animations.length,
    totalMs,
    staggered: new Set(finite.filter((a) => a.props.includes("opacity") || /opacity/.test(a.name)).map((a) => a.target)).size,
    lastTargets: sorted.slice(0, 3).map((a) => `${a.target || a.name} (${Math.round(a.delay + a.duration)}ms)`),
    scaleFromZero: finite.filter((a) => a.minScale !== null && a.minScale < 0.5 && a.area > 0.02).map((a) => a.target || a.name),
    layout: layoutOf(animations),
  };
}

function layoutOf(animations) {
  return [...new Set(animations.filter((a) => a.area > 0.05 && (a.props.some((p) => LAYOUT_PROPS.test(p)) || (a.type === "CSSTransition" && LAYOUT_PROPS.test(a.name)))).map((a) => `${a.target || "?"}: ${a.type === "CSSTransition" ? a.name : a.props.filter((p) => LAYOUT_PROPS.test(p)).join(", ")}`))];
}

// ---------- Motion plan ----------

const PURPOSES = { feedback: "feedback", origin: "origin", guide: "guide", brand: "brand" };
// Longest duration allowed per feel (ms, delay included); highlight moments are all relaxed to 1200ms
const FEEL_MAX = { snap: 350, glide: 650, flow: 750, pop: 500, out: 300, exit: 300 };

export function loadPlan(path) {
  let raw;
  try { raw = JSON.parse(readFileSync(path, "utf8")); } catch (error) { throw new Error(`cannot read motion plan ${path}: ${error.message}`); }
  const items = Array.isArray(raw) ? raw : raw.items;
  if (!Array.isArray(items) || !items.length) throw new Error("the motion plan needs an items array with at least one entry");
  const problems = [];
  items.forEach((it, i) => {
    const at = `item ${i + 1} "${it?.name ?? "unnamed"}"`;
    if (!it || typeof it !== "object") return problems.push(`${at} is not an object`);
    if (!it.name) problems.push(`${at} lacks name`);
    try { parseAction(String(it.trigger || "")); } catch { problems.push(`${at} has an invalid trigger: ${it.trigger} (write click:selector, hover:selector, key:Escape and so on)`); }
    if (!PURPOSES[it.purpose]) problems.push(`${at}: purpose must be one of feedback / origin / guide / brand`);
    if (it.feel && it.feel !== "none" && !FEEL_MAX[it.feel]) problems.push(`${at}: feel must be ${Object.keys(FEEL_MAX).join(" / ")} or none`);
  });
  if (problems.length) throw new Error("the motion plan has problems:\n  " + problems.join("\n  "));
  return {
    items: items.map((it) => ({ ...it, purpose: PURPOSES[it.purpose], highlight: Boolean(it.highlight), feel: it.feel || "glide" })),
    timelines: (raw.timelines || []).map((t) => ({ ms: Math.min(20000, Number(t.ms) || 4000), focus: t.focus || null })),
    scrollFilms: raw.scrollFilms || [],
  };
}

const finiteEnd = (anims) => Math.round(Math.max(0, ...anims.filter((a) => a.iterations !== Infinity && a.iterations !== null).map((a) => a.delay + a.duration * (a.iterations || 1))));

// ---------- Main program ----------

function parseArgs(argv) {
  const opts = { actions: [], timelines: [], scrollFilms: [], plan: null, audit: false, viewport: "1440x900", out: "motion-check", slow: 10, scroll: true, reducedCheck: true, json: false, target: null };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--action") opts.actions.push(parseAction(argv[++i]));
    else if (a === "--viewport") opts.viewport = argv[++i];
    else if (a === "--timeline") { const [ms, focus] = String(argv[++i]).split("@"); if (!(Number(ms) > 0)) throw new Error("--timeline needs ms, e.g. 6000 or 6000@#hero"); opts.timelines.push({ ms: Math.min(20000, Number(ms)), focus: focus || null }); }
    else if (a === "--scroll-film") opts.scrollFilms.push(argv[++i]);
    else if (a === "--plan") opts.plan = argv[++i];
    else if (a === "--audit") opts.audit = true;
    else if (a === "--out") opts.out = argv[++i];
    else if (a === "--slow") opts.slow = Math.max(1, Number(argv[++i]) || 10);
    else if (a === "--no-scroll") opts.scroll = false;
    else if (a === "--no-reduced") opts.reducedCheck = false;
    else if (a === "--json") opts.json = true;
    else if (!a.startsWith("--") && !opts.target) opts.target = a;
    else throw new Error(`unknown argument: ${a}`);
  }
  if (!opts.target) throw new Error("needs a page path or URL");
  const [w, h] = opts.viewport.split("x").map(Number);
  if (!w || !h) throw new Error("--viewport format is widthxheight, e.g. 390x844");
  opts.width = w; opts.height = h;
  return opts;
}

export async function check(opts) {
  const url = /^(https?|file):/.test(opts.target) ? opts.target : pathToFileURL(resolve(opts.target)).href;
  if (url.startsWith("file:") && !existsSync(new URL(url))) throw new Error(`file does not exist: ${opts.target}`);
  const out = resolve(opts.out);
  mkdirSync(out, { recursive: true });
  const plan = opts.plan ? loadPlan(opts.plan) : null;
  const browser = await launch();
  const ctx = { browser, out, slow: opts.slow, sheetIndex: 0 };
  const report = { url, out, viewport: opts.viewport, styles: null, load: null, loops: [], scroll: null, actions: [], plan: null, audit: null, films: [], reduced: null, longFrames: [], errors: [], sheets: [] };
  try {
    const page = await openPage(browser, opts);
    // First-screen entrance: record frame sheets
    // Slow all animations before loading; screenshots stall during load, so record after load, and the slowed entrance animation is still captured
    await page.send("Animation.setPlaybackRate", { playbackRate: 1 / ctx.slow });
    const t0 = Date.now() / 1000;
    await navigate(page, url);
    startRecording(page);
    await settle(page, 4000 * ctx.slow, 300);
    await stopRecording(page);
    await page.send("Animation.setPlaybackRate", { playbackRate: 1 });
    await resolvePending(page);
    report.load = summarizeLoad(page.animations);
    const loadSheet = await writeSheet(ctx, page.frames, t0, "first-screen entrance");
    if (loadSheet) report.sheets.push(loadSheet);
    report.styles = await evaluate(page, auditStyles);
    report.loops = await evaluate(page, () => document.getAnimations().filter((a) => a.effect?.getTiming().iterations === Infinity && a.effect.target).filter((a) => { const r = a.effect.target.getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight && r.width > 0; }).map((a) => { const el = a.effect.target; return el.tagName.toLowerCase() + [...el.classList].slice(0, 2).map((c) => "." + c).join(""); }));
    if (opts.scroll) report.scroll = await scrollCheck(page);
    if (opts.audit) {
      ctx.sheets = [];
      await evaluate(page, () => scrollTo(0, 0));
      report.audit = await runAudit(page, ctx);
      report.sheets.push(...ctx.sheets);
      writeFileSync(join(out, "motion-plan.draft.json"), JSON.stringify(draftPlan(report.audit), null, 2));
      report.audit.draft = join(out, "motion-plan.draft.json");
    }
    for (const action of opts.actions) {
      const result = await runAction(page, action, ctx);
      report.actions.push({ action: action.raw, pressFeedback: result.pressFeedback ?? null, restarted: result.restarted || [], sheet: result.sheet, layout: layoutOf(result.animations), animations: result.animations.map(({ type, name, duration, delay, iterations, easing, target, props, minScale, area }) => ({ type, name, duration: Math.round(duration), delay: Math.round(delay), iterations, easing, target, props, minScale, area: Number((area || 0).toFixed(3)) })) });
      if (result.sheet) report.sheets.push(result.sheet);
    }
    if (plan) {
      report.plan = [];
      for (const item of plan.items) {
        const result = await runAction(page, parseAction(item.trigger), ctx);
        const end = finiteEnd(result.animations);
        const limit = item.highlight ? 1200 : FEEL_MAX[item.feel] ?? Infinity;
        report.plan.push({ name: item.name, trigger: item.trigger, purpose: item.purpose, feel: item.feel, highlight: item.highlight, animations: result.animations.length, endMs: end, limitMs: limit, pressFeedback: result.pressFeedback ?? null, sheet: result.sheet });
        if (result.sheet) report.sheets.push(result.sheet);
      }
    }
    for (const t of [...opts.timelines, ...(plan?.timelines || [])]) {
      const film = await timelineFilm(page, ctx, t);
      report.films.push(film);
      if (film.sheet) report.sheets.push(film.sheet);
    }
    for (const sel of [...opts.scrollFilms, ...(plan?.scrollFilms || [])]) {
      const film = await scrollFilm(page, ctx, sel);
      report.films.push(film);
      if (film.sheet) report.sheets.push(film.sheet);
    }
    report.longFrames = (await evaluate(page, () => window.__longFrames || [])).filter((d) => d > 50);
    report.errors = page.errors.slice(0, 5);
    await page.dispose();
    if (opts.reducedCheck) {
      const reduced = await openPage(browser, { ...opts, reduced: true });
      await navigate(reduced, url);
      await settle(reduced, 3000);
      await resolvePending(reduced);
      const moving = reduced.animations.filter((a) => a.duration > 0 && (a.props.some((p) => /transform|translate|scale|rotate/.test(p)) || (a.type === "CSSTransition" && /transform|translate|scale|rotate/.test(a.name))));
      report.reduced = { moving: [...new Set(moving.map((a) => a.target || a.name))], plan: [], audit: [] };
      if (report.audit) {
        for (const it of report.audit.items.filter((x) => x.kind === "overlay")) {
          await evaluate(reduced, (script) => { window.__mcOverlay = eval(script); document.querySelectorAll("[data-mc-overlay],[data-mc-seen]").forEach((el) => { delete el.dataset.mcOverlay; delete el.dataset.mcSeen; }); window.__mcOverlay.mark(); }, OVERLAY_SCRIPT);
          let pt; try { pt = await center(reduced, it.selector); } catch { continue; }
          await mouse(reduced, "mousePressed", pt.x, pt.y); await mouse(reduced, "mouseReleased", pt.x, pt.y);
          await sleep(40);
          const info = await reduced.send("Runtime.evaluate", { expression: `(() => { const ov = window.__mcOverlay.find()[0]; if (!ov) return null; return document.getAnimations().filter((a) => a.effect && a.effect.target && (a.effect.target === ov || ov.contains(a.effect.target))).some((a) => a.effect.getKeyframes().some((f) => (f.transform && f.transform !== 'none') || (f.translate && f.translate !== 'none') || (f.scale && f.scale !== 'none' && f.scale !== '1'))); })()`, returnByValue: true });
          if (info.result?.value) report.reduced.audit.push(it.label || it.selector);
          await reduced.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
          await reduced.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
          await mouse(reduced, "mousePressed", 6, 6); await mouse(reduced, "mouseReleased", 6, 6);
          await sleep(400);
        }
      }
      if (plan) {
        for (const item of plan.items) {
          const before = reduced.animations.length;
          try { await runAction(reduced, parseAction(item.trigger), { ...ctx, slow: 1, noSheet: true }); } catch { continue; }
          await resolvePending(reduced);
          const moved = reduced.animations.slice(before).filter((a) => a.duration > 0 && (a.props.some((p) => /transform|translate|scale|rotate/.test(p)) || (a.type === "CSSTransition" && /transform|translate|scale|rotate/.test(a.name))));
          if (moved.length) report.reduced.plan.push(`${item.name} → ${[...new Set(moved.map((a) => a.target || a.name))].slice(0, 2).join(", ")}`);
        }
      }
      await reduced.dispose();
    }
  } finally { await browser.close(); }
  report.issues = judge(report);
  writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2));
  return report;
}

function print(report) {
  const icon = { error: "✗", warn: "!" };
  const lines = [`Motion check · ${report.url} · ${report.viewport}`, `First screen: ${report.load.count} animations, entrance ${report.load.totalMs}ms in total; ${report.loops.length} looping animations`];
  if (report.scroll) lines.push(`Scroll: triggered ${report.scroll.total} animations, ${report.scroll.revealed.length} of them fade-in reveals`);
  for (const a of report.actions) lines.push(`Action "${a.action}": ${a.animations.length} animations${a.pressFeedback === false ? ", no press feedback" : ""}`);
  if (report.audit) {
    const d = report.audit.discovered;
    lines.push(`Audit: found ${d.overlays} overlay triggers (${report.audit.items.filter((x) => x.kind === "overlay").length} actually opened), ${d.tabs} tab groups, ${d.accordions} accordions, ${d.buttons} first-screen buttons`);
    for (const x of report.audit.items.filter((i) => i.kind === "overlay")) lines.push(`  · ${x.label || x.selector} → ${x.open.name}: enter ${x.open.animations ? x.open.maxMs + "ms" : scripted(x.open.js) ? `script-driven about ${x.open.js.ms}ms` : "no animation"}, exit ${x.close?.animations ? x.close.maxMs + "ms" : !x.closed ? "could not close" : scripted(x.close?.js ?? x.closeJs) ? `script-driven about ${(x.close?.js ?? x.closeJs).ms}ms` : "no animation"}`);
    lines.push(`  Motion plan draft: ${report.audit.draft}`);
  }
  if (report.plan) lines.push(`Motion plan: ${report.plan.length} items, ${report.plan.filter((p) => p.animations && p.endMs <= p.limitMs).length} done as planned`);
  for (const f of report.films) lines.push(`${f.type === "scroll" ? "Scroll recording" : "Timeline recording"} ${f.target || "full screen"}: ${f.frames} frames, ${f.distinct} distinct pictures`);
  lines.push("");
  if (!report.issues.length) lines.push("✓ No common issues found. Still open the frame sheets and look at the feel.");
  for (const issue of report.issues) {
    lines.push(`${icon[issue.level]} ${issue.message}`);
    for (const item of issue.items) lines.push(`    · ${item}`);
    if (issue.count > issue.items.length) lines.push(`    · ${issue.count - issue.items.length} more`);
  }
  lines.push("", "Frame sheets (open in an image viewer to check the feel):", ...report.sheets.map((s) => `  ${s}`), `Full data: ${join(report.out, "report.json")}`);
  console.log(lines.join("\n"));
}

if (import.meta.url === pathToFileURL(process.argv[1] || "").href) {
  let opts;
  try { opts = parseArgs(process.argv.slice(2)); } catch (error) { console.error(error.message + "\nUsage in the comment at the top of the file: node scripts/motion_check.mjs <page> [--action click:selector] [--json]"); process.exit(2); }
  check(opts).then((report) => {
    if (opts.json) console.log(JSON.stringify(report, null, 2)); else print(report);
    process.exit(report.issues.some((i) => i.level === "error") ? 1 : 0);
  }).catch((error) => { console.error(error.message); process.exit(2); });
}
