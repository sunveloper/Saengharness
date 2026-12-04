// Water ripple: draws an image into a canvas; "poke" it at a point and the image refracts and glints in rings of ripples like a water surface, then slowly calms.
// Usage: const water = createWater(canvas, imageUrl, { posX: .5, posY: .55, squash: 1 }); await water.ready; water.poke(x, y);
// squash: ripples on water seen at an angle are flattened ellipses; give the vertical ratio (about 0.4 for a distant pond, 1 for a photo seen head-on).
// Coordinates are canvas CSS pixels. With "reduce motion" on, poke does nothing.
// Parameters: poke(x, y, { amp = 9, wavelength = 22, speed = 0.19, duration = 1500, delay = 0 }); reset() stops at once and restores the original image.

const reduceMotion = () => typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;

export function createWater(canvas, src, { posX = 0.5, posY = 0.5, dpr = Math.min(2, globalThis.devicePixelRatio || 1), squash = 1 } = {}) {
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  let base = null, out = null, w = 0, h = 0, raf = 0;
  const waves = [];

  function draw(img) {
    const cw = canvas.clientWidth, ch = canvas.clientHeight;
    w = canvas.width = Math.round(cw * dpr);
    h = canvas.height = Math.round(ch * dpr);
    // Crop matching CSS background-size: cover + background-position
    const s = Math.max(w / img.naturalWidth, h / img.naturalHeight);
    const sw = w / s, sh = h / s;
    ctx.drawImage(img, (img.naturalWidth - sw) * posX, (img.naturalHeight - sh) * posY, sw, sh, 0, 0, w, h);
    base = ctx.getImageData(0, 0, w, h);
    out = ctx.createImageData(w, h);
  }

  const ready = new Promise((resolve) => {
    const img = new Image();
    img.decoding = "async";
    img.onload = () => { draw(img); resolve(); };
    img.src = src;
  });

  function frame(now) {
    const dst = out.data;
    const srcB = base.data;
    dst.set(srcB);
    let alive = false;
    for (const wv of waves) {
      const t = now - wv.start;
      if (t < 0 || t > wv.duration) continue;
      alive = true;
      const k = t / wv.duration;
      const env = (1 - k) * (1 - k) * Math.min(1, t / 140); // energy decays over time; eases in over the first 140ms so it never "pops" in
      const front = wv.speed * t * dpr;              // wavefront radius (horizontal)
      const lambda = wv.wavelength * dpr;
      const amp = wv.amp * dpr * env;
      const reach = front + lambda;                  // extend only one wavelength beyond the front, saves computation
      const x0 = Math.max(0, Math.floor(wv.x - reach)), x1 = Math.min(w - 1, Math.ceil(wv.x + reach));
      const y0 = Math.max(0, Math.floor(wv.y - reach * squash)), y1 = Math.min(h - 2, Math.ceil(wv.y + reach * squash));
      for (let y = y0; y <= y1; y++) {
        const dy = (y - wv.y) / squash;
        for (let x = x0; x < x1; x++) {
          const dx = x - wv.x;
          const r = Math.sqrt(dx * dx + dy * dy) || 1;
          const u = (r - front) / lambda;            // position relative to the wavefront, in wavelengths
          if (u < -3 || u > 1) continue;
          // the Gaussian envelope is near 0 at both ends, no hard edge; two or three fading ripples trail behind the front
          const shape = Math.exp(-(u + 1) * (u + 1));
          const phase = u * Math.PI * 2;
          // direction is unstable near the center, so displacement shrinks to 0 there, no starburst
          const d = amp * Math.sin(phase) * shape * Math.min(1, r / (lambda * 1.2));
          // bilinear sampling, no jagged refraction edges
          const fx = Math.min(w - 1.001, Math.max(0, x - (dx / r) * d));
          const fy = Math.min(h - 1.001, Math.max(0, y - (dy / r) * d * squash));
          const ix = fx | 0, iy = fy | 0, ax = fx - ix, ay = fy - iy;
          const i00 = (iy * w + ix) * 4, i10 = i00 + 4, i01 = i00 + w * 4, i11 = i01 + 4;
          const di = (y * w + x) * 4;
          // crests facing the light brighten slightly like reflections on water; too bright becomes a white halo
          const light = 1 + Math.cos(phase) * shape * env * 0.1;
          for (let c = 0; c < 3; c++) {
            const top = srcB[i00 + c] + (srcB[i10 + c] - srcB[i00 + c]) * ax;
            const bot = srcB[i01 + c] + (srcB[i11 + c] - srcB[i01 + c]) * ax;
            dst[di + c] = Math.min(255, (top + (bot - top) * ay) * light);
          }
        }
      }
    }
    ctx.putImageData(out, 0, 0);
    for (let i = waves.length - 1; i >= 0; i--) if (now - waves[i].start > waves[i].duration) waves.splice(i, 1);
    raf = alive || waves.length ? requestAnimationFrame(frame) : 0;
  }

  return {
    ready,
    // Poke: x, y are CSS pixels
    poke(x, y, { amp = 9, wavelength = 22, speed = 0.19, duration = 1500, delay = 0 } = {}) {
      if (!base || reduceMotion()) return;
      waves.push({ x: x * dpr, y: y * dpr, amp, wavelength, speed, duration, start: performance.now() + delay });
      if (!raf) raf = requestAnimationFrame(frame);
    },
    reset() {
      waves.length = 0;
      if (raf) cancelAnimationFrame(raf);
      raf = 0;
      if (base) ctx.putImageData(base, 0, 0);
    },
  };
}
