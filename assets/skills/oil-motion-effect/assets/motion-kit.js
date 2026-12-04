// motion-kit: the six things most often repeated in interface motion; zero dependencies, framework-agnostic, built on native browser Web Animations.
// Copy into the project and import directly; in React, Vue or Svelte call it in a post-mount callback.
//
//   import { feel, press, enter, exit, stagger, flip, morphClip, countTo, scrub, drag } from "./motion-kit.js";
//
// Every function keeps three rules: with "reduce motion" on, keep only opacity, no translate or scale;
// a new animation interrupting an old one continues from the current look, never jumping back to the start; the returned Promise resolves when the animation ends (or is interrupted).

// ---------- Feel ----------

const SETTLE = 0.005;

/**
 * Computes a CSS linear() curve and duration from response (seconds) and bounce (0–0.9), same algorithm as scripts/spring.mjs.
 * velocity is the relative starting velocity (full travels per second, positive toward the target): on release hand the finger's velocity to the animation instead of starting from rest.
 */
export function spring(response, bounce = 0, velocity = 0) {
  const omega = (2 * Math.PI) / response;
  const zeta = 1 - bounce;
  const x = (t) => {
    if (zeta >= 1) return 1 - Math.exp(-omega * t) * (1 + (omega - velocity) * t);
    const wd = omega * Math.sqrt(1 - zeta * zeta);
    return 1 - Math.exp(-zeta * omega * t) * (Math.cos(wd * t) + ((zeta * omega - velocity) / wd) * Math.sin(wd * t));
  };
  let duration = 0;
  for (let t = 4; t >= 0; t -= 0.001) if (Math.abs(1 - x(t)) > SETTLE) { duration = t + 0.001; break; }
  const n = Math.min(40, Math.max(12, Math.round((duration * 1000) / 16)));
  const pts = [];
  for (let i = 0; i <= n; i++) pts.push(i === n ? 1 : Number(x((duration * i) / n).toFixed(4)));
  return { easing: `linear(${pts.join(", ")})`, duration: Math.round(duration * 1000) };
}

// response and bounce of the four feels; drag() recomputes the curve on release with the same spring plus an initial velocity
const SPRINGS = { snap: [0.28, 0.12], glide: [0.42, 0], flow: [0.5, 0], pop: [0.32, 0.32] };

/** Four feels, the same presets as spring.mjs --tokens; plus two plain curves. */
export const feel = {
  snap: spring(...SPRINGS.snap),
  glide: spring(...SPRINGS.glide),
  flow: spring(...SPRINGS.flow),
  pop: spring(...SPRINGS.pop),
  out: { easing: "cubic-bezier(0.23, 1, 0.32, 1)", duration: 200 },
  exit: { easing: "cubic-bezier(0.55, 0, 1, 0.45)", duration: 140 },
};

const pick = (f) => (typeof f === "string" ? feel[f] : f) || feel.glide;

export const reduced = () => typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;

// Opacity-only keyframes: for "reduce motion"
const opacityOnly = (frames) => frames.map((f) => ("opacity" in f ? { opacity: f.opacity, offset: f.offset } : { offset: f.offset }));

/** Plays an animation on an element. Interrupts motion-kit animations on the same element and starts from the current look. */
export function play(el, frames, { feel: f = "glide", duration, delay = 0, fill = "both" } = {}) {
  const k = pick(f);
  let keyframes = frames;
  if (reduced()) keyframes = opacityOnly(frames);
  const previous = el.getAnimations().filter((a) => a.id === "motion-kit");
  const running = previous.filter((a) => a.playState === "running");
  if (running.length) {
    // A real interruption: the old animation is still playing. Take over only the properties it is animating, using the current picture as the start, so nothing jumps back;
    // properties the old animation does not touch keep the new animation's own start (e.g. a press scale must not change the start of a clip morph)
    const busy = new Set(running.flatMap((a) => a.effect.getKeyframes().flatMap((k) => Object.keys(k))));
    const cs = getComputedStyle(el);
    const first = { ...keyframes[0] };
    for (const key of Object.keys(keyframes[keyframes.length - 1])) if (key !== "offset" && key !== "easing" && busy.has(key)) first[key] = cs[key];
    keyframes = [first, ...keyframes.slice(1)];
  }
  // Old animations already finished and resting on their last frame are cleared too, so they do not stack on the element
  previous.forEach((a) => a.cancel());
  const anim = el.animate(keyframes, { duration: duration ?? k.duration, easing: k.easing, delay, fill });
  anim.id = "motion-kit";
  return anim.finished.catch(() => {}).then(() => anim);
}

// ---------- 1. Press feedback ----------

/**
 * Shrinks to scale at once on press, springs back with snap on release. Keyboard Space and Enter work the same. Returns a teardown function.
 * Animates the separate scale property, not transform: the element's own hover offset and rotation still work;
 * after the spring-back finishes the animation is removed and styling goes back to CSS. Moving the pointer out without a press plays no spring-back.
 */
export function press(el, { scale = 0.97 } = {}) {
  let held = false;
  const down = () => {
    if (held) return;
    held = true;
    play(el, [{ scale: "1" }, { scale: String(scale) }], { feel: "out", duration: 90 });
  };
  const up = () => {
    if (!held) return;
    held = false;
    play(el, [{ scale: String(scale) }, { scale: "1" }], { feel: "snap" }).then((anim) => { if (anim.playState === "finished") anim.cancel(); });
  };
  const key = (e) => { if (e.key !== " " && e.key !== "Enter") return; if (e.type === "keyup") up(); else if (!e.repeat) down(); };
  const events = [["pointerdown", down], ["pointerup", up], ["pointerleave", up], ["pointercancel", up], ["blur", up], ["keydown", key], ["keyup", key]];
  events.forEach(([type, fn]) => el.addEventListener(type, fn));
  return () => events.forEach(([type, fn]) => el.removeEventListener(type, fn));
}

// ---------- 2. Enter and exit ----------

const offsetFrom = (from, distance) => ({ up: `0 ${distance}px`, down: `0 ${-distance}px`, left: `${distance}px 0`, right: `${-distance}px 0` })[from] || "0 0";

/** Enter: from distance px in the from direction, scale times, transparent, into place. Overlays point origin at the position that triggered them. */
export function enter(el, { from = "up", distance = 10, scale = 1, feel: f = "glide", delay = 0, origin } = {}) {
  if (origin) el.style.transformOrigin = origin;
  el.hidden = false;
  return play(el, [
    { opacity: 0, translate: offsetFrom(from, distance), scale: String(scale) },
    { opacity: 1, translate: "0 0", scale: "1" },
  ], { feel: f, delay });
}

/** Exit: about 65% of the enter duration, with an accelerating curve; sets hidden when done (removed directly when remove: true). */
export async function exit(el, { to = "down", distance = 6, scale = 1, feel: f = "glide", remove = false } = {}) {
  const d = Math.round(pick(f).duration * 0.65);
  const anim = await play(el, [
    { opacity: 1, translate: "0 0", scale: "1" },
    { opacity: 0, translate: offsetFrom(to === "down" ? "down" : to, -distance), scale: String(scale) },
  ], { feel: "exit", duration: Math.min(d, 260) });
  if (anim.playState === "finished") remove ? el.remove() : (el.hidden = true);
  return anim;
}

// ---------- 3. Staggered entrance ----------

/** A group of elements enters one after another; total at most maxTotal (default 800ms), intervals compressed automatically when exceeded. */
export function stagger(els, { gap = 60, maxTotal = 800, ...opts } = {}) {
  const list = [...els];
  const dur = pick(opts.feel || "glide").duration;
  const step = list.length > 1 ? Math.min(gap, Math.max(0, (maxTotal - dur) / (list.length - 1))) : 0;
  return Promise.all(list.map((el, i) => enter(el, { ...opts, delay: (opts.delay || 0) + Math.round(i * step) })));
}

// ---------- 4. Shared element (the smallest unit of a one take) ----------

const rectOf = (el) => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; };

/**
 * Moves el from first's position and size to its current position and size (FLIP).
 * Usage: const first = measure(el); change the layout (move container, expand, switch in-page view); await flip(el, first);
 * first may also be another element (e.g. a thumbnail in a list), for "thumbnail grows into detail".
 */
export function measure(el) { return { ...rectOf(el), radius: getComputedStyle(el).borderRadius }; }

export function flip(el, first, { feel: f = "glide", radius = true } = {}) {
  const a = first instanceof Element ? measure(first) : first;
  const b = measure(el);
  if (!b.w || !b.h) return Promise.resolve();
  const dx = a.x - b.x, dy = a.y - b.y, sx = a.w / b.w, sy = a.h / b.h;
  const frames = [
    { transformOrigin: "0 0", transform: `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`, ...(radius ? { borderRadius: a.radius } : {}) },
    { transformOrigin: "0 0", transform: "none", ...(radius ? { borderRadius: b.radius } : {}) },
  ];
  // The end is the element's own look: remove the animation when done so it does not sit on the element covering transform or transform-origin set later
  const release = (anim) => { if (anim.playState === "finished") anim.cancel(); return anim; };
  if (reduced()) return play(el, [{ opacity: 0 }, { opacity: 1 }], { feel: "out" }).then(release);
  return play(el, frames, { feel: f }).then(release);
}

// ---------- Continuous morph: turn one area into another shape with a clip ----------

/**
 * Grows el's visible area from the position and shape of from (an element or an {x,y,w,h} screen rect) into el itself (folds back when reverse: true).
 * Uses clip-path instead of scaling so corners and text are not stretched: a button growing into a panel, a progress bar shrinking into a circle at its right end, a card folding back into its list slot all use it.
 */
export function morphClip(el, from, { feel: f = "glide", radius = 12, fromRadius = 999, reverse = false } = {}) {
  const a = from instanceof Element ? from.getBoundingClientRect() : { left: from.x, top: from.y, right: from.x + from.w, bottom: from.y + from.h };
  const b = el.getBoundingClientRect();
  const small = `inset(${a.top - b.top}px ${b.right - a.right}px ${b.bottom - a.bottom}px ${a.left - b.left}px round ${fromRadius}px)`;
  const full = `inset(0px 0px 0px 0px round ${radius}px)`;
  if (reduced()) return play(el, reverse ? [{ opacity: 1 }, { opacity: 0 }] : [{ opacity: 0 }, { opacity: 1 }], { feel: "out" });
  const frames = reverse ? [{ clipPath: full }, { clipPath: small }] : [{ clipPath: small }, { clipPath: full }];
  // Folding back uses an accelerating curve and is faster; expanding uses the feel curve
  return reverse ? play(el, frames, { feel: "exit", duration: Math.round(pick(f).duration * 0.5) }) : play(el, frames, { feel: f });
}

/** Number rolls from from to to (cubic deceleration); format decides the display. With reduced motion the result shows directly. */
export function countTo(el, from, to, { duration = 480, format = (v) => Math.round(v).toLocaleString() } = {}) {
  if (reduced()) { el.textContent = format(to); return Promise.resolve(); }
  return new Promise((done) => {
    // Take the start from the first frame's own timestamp, never mixed with performance.now(): the two clocks are not guaranteed in sync (they drift when dev tools slow animations)
    let t0;
    const tick = (now) => {
      t0 ??= now;
      const k = Math.min(1, (now - t0) / duration);
      el.textContent = format(from + (to - from) * (1 - Math.pow(1 - k, 3)));
      k < 1 ? requestAnimationFrame(tick) : done();
    };
    requestAnimationFrame(tick);
  });
}

// ---------- 5. Scroll progress (one take) ----------

/**
 * Sticky scroll area: the section is tall with one sticky screen inside. Scroll progress p (0–1) follows with inertia and render(p) is called each frame.
 * With "reduce motion" on it does not follow scrolling and calls render(still) once. Returns a teardown function.
 */
export function scrub(section, render, { follow = 0.16, still = 0.45 } = {}) {
  if (reduced()) { render(still); return () => {}; }
  let target = 0, current = 0, raf = 0;
  const progress = () => { const r = section.getBoundingClientRect(); const span = r.height - innerHeight; return span > 0 ? Math.min(1, Math.max(0, -r.top / span)) : 0; };
  const loop = () => {
    current += (target - current) * follow;
    if (Math.abs(target - current) < 0.0005) current = target;
    render(current);
    raf = current === target ? 0 : requestAnimationFrame(loop);
  };
  const onScroll = () => { target = progress(); if (!raf) raf = requestAnimationFrame(loop); };
  addEventListener("scroll", onScroll, { passive: true });
  addEventListener("resize", onScroll);
  onScroll();
  render(current);
  return () => { removeEventListener("scroll", onScroll); removeEventListener("resize", onScroll); cancelAnimationFrame(raf); };
}

/** One-take interpolation helpers: map p to 0–1 of a segment, then interpolate between two rects. */
export const segment = (p, a, b) => Math.min(1, Math.max(0, (p - a) / (b - a)));
export const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
export const lerp = (a, b, t) => a + (b - a) * t;
export const lerpRect = (a, b, t) => ({ x: lerp(a.x, b.x, t), y: lerp(a.y, b.y, t), w: lerp(a.w, b.w, t), h: lerp(a.h, b.h, t) });

// ---------- 6. Follow-the-finger drag ----------

/** Rubber band past the bounds: the farther you pull the more resistance, travelling at most about limit px extra */
export const rubber = (over, limit = 120) => (over * limit * 0.55) / (limit + 0.55 * Math.abs(over));

/**
 * Lets el follow the finger along one axis: follows on press (no waiting for animations; pressing during a spring-back takes over from the current position),
 * rubber-band resistance beyond [min, max]; on release computes velocity from the last 100ms of the track, projects the landing point project ms ahead,
 * snaps to the nearest entry in snaps (without snaps it stops at the projected point, clamped to range), and hands the release velocity to the spring.
 * Movement is written to el's translate. Returns { get, set(value, animate), destroy }.
 */
export function drag(el, { axis = "y", min = 0, max = 0, snaps = null, feel: f = "glide", handle = el, project = 140, onMove, onRelease, onSettle } = {}) {
  const key = axis === "x" ? "clientX" : "clientY";
  const css = (v) => (axis === "x" ? `${v}px 0px` : `0px ${v}px`);
  const read = () => { const t = getComputedStyle(el).translate; if (!t || t === "none") return 0; const parts = t.split(" "); return parseFloat(parts[axis === "x" ? 0 : 1] ?? "0") || 0; };
  const write = (v) => { el.style.translate = css(v); };
  const stop = () => el.getAnimations().filter((a) => a.id === "motion-kit-drag").forEach((a) => a.cancel());
  const nearest = (v) => snaps.reduce((a, b) => (Math.abs(b - v) < Math.abs(a - v) ? b : a));
  let pos = read(), pointer = null, grabAt = 0, grabPos = 0, moved = false, samples = [];
  // Leave touch-action alone when a stylesheet or inline style already set it; only when unset (auto) give the other axis to page scrolling
  if (getComputedStyle(handle).touchAction === "auto") handle.style.touchAction = axis === "x" ? "pan-y" : "pan-x";

  const settle = (to, velocity = 0, animate = true) => {
    const from = read();
    stop();
    pos = to;
    write(to);
    const distance = to - from;
    if (!animate || reduced() || Math.abs(distance) < 0.5) { onMove?.(to); onSettle?.(to); return Promise.resolve(); }
    const [response, bounce] = SPRINGS[typeof f === "string" && SPRINGS[f] ? f : "glide"];
    const k = spring(response, bounce, Math.max(-20, Math.min(40, (velocity * 1000) / distance)));
    const anim = el.animate([{ translate: css(from) }, { translate: css(to) }], { duration: k.duration, easing: k.easing });
    anim.id = "motion-kit-drag";
    // During the spring-back report the current position to onMove every frame, so things following it (mask, indicator, the page below) never detach from the panel
    const follow = () => { if (anim.playState !== "running") return; onMove(read()); requestAnimationFrame(follow); };
    if (onMove) requestAnimationFrame(follow);
    return anim.finished.then(() => { onMove?.(to); onSettle?.(to); }, () => {});
  };

  const down = (e) => {
    if (pointer !== null || (e.pointerType === "mouse" && e.button !== 0)) return;
    pointer = e.pointerId;
    try { handle.setPointerCapture(pointer); } catch { /* pointer already released, or capture unsupported */ }
    pos = read(); stop(); write(pos); // pressing during a spring-back: take over from the current picture, no jump
    grabAt = e[key]; grabPos = pos; moved = false;
    samples = [{ t: e.timeStamp, v: e[key] }];
  };
  const move = (e) => {
    if (e.pointerId !== pointer) return;
    const raw = grabPos + e[key] - grabAt;
    if (Math.abs(e[key] - grabAt) > 4) moved = true;
    pos = raw < min ? min - rubber(min - raw) : raw > max ? max + rubber(raw - max) : raw;
    write(pos);
    samples.push({ t: e.timeStamp, v: e[key] });
    while (samples.length > 2 && e.timeStamp - samples[0].t > 100) samples.shift();
    onMove?.(pos);
  };
  const up = (e) => {
    if (e.pointerId !== pointer) return;
    try { handle.releasePointerCapture(pointer); } catch { /* same as above */ }
    pointer = null;
    const first = samples[0], last = samples[samples.length - 1];
    // A finger resting more than 80ms before release counts as no velocity
    const velocity = last.t - first.t > 0 && e.timeStamp - last.t < 80 ? (last.v - first.v) / (last.t - first.t) : 0;
    const projected = pos + velocity * project;
    let target = snaps?.length ? nearest(projected) : Math.min(max, Math.max(min, projected));
    const chosen = onRelease?.({ pos, velocity, projected, target });
    if (typeof chosen === "number") target = chosen;
    if (moved) { const eat = (ev) => { ev.stopPropagation(); ev.preventDefault(); }; handle.addEventListener("click", eat, { capture: true, once: true }); setTimeout(() => handle.removeEventListener("click", eat, { capture: true }), 0); }
    settle(target, velocity);
  };
  const events = [["pointerdown", down], ["pointermove", move], ["pointerup", up], ["pointercancel", up]];
  events.forEach(([type, fn]) => handle.addEventListener(type, fn));
  return { get: () => pos, set: (value, animate = true) => settle(value, 0, animate), destroy: () => { stop(); events.forEach(([type, fn]) => handle.removeEventListener(type, fn)); } };
}
