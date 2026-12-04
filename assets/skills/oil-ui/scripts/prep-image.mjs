#!/usr/bin/env node
// Local web-image preparation. Node 22+, Chrome/Chromium/Edge, no npm dependencies.
import { readFileSync, readdirSync, lstatSync, mkdirSync, writeFileSync, realpathSync } from 'node:fs';
import { basename, extname, join, posix, resolve, win32 } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createChrome } from './chrome.mjs';

const HELP = `Common commands:
  node <skill>/scripts/prep-image.mjs image.png --out assets/web
  node <skill>/scripts/prep-image.mjs a.png b.jpg --width 960px --out assets/web
  node <skill>/scripts/prep-image.mjs originals --widths 480,960,1600 --sizes "(max-width: 600px) 100vw, 50vw"
  node <skill>/scripts/prep-image.mjs image.png --crop 16:9 --focus right --width 1200
  node <skill>/scripts/prep-image.mjs cutout.png --trim

Usage: node <skill>/scripts/prep-image.mjs <local image or directory> [...] [options]
  --out <dir>        default ./web-images; --dir and --output are synonyms. Never overwrites an existing file; a name clash gets a number.
  --width <max width> default 1600; --max-width and --resize are synonyms. Only shrinks, never enlarges.
  --widths <list>    output several sizes at once, comma or space separated; sizes above the original width merge into the original width.
  --sizes <value>    HTML sizes, default 100vw; fill in to match the actual page layout.
  --format <format> webp (default), png, jpeg/jpg; converting a transparent image to JPEG is an error, use WebP/PNG instead.
  --quality <q>     default 82, range 1–100; 82% and 0.82 also work. Not accepted for PNG.
  --crop <ratio>    e.g. 16:9, 16/9, 16x9 or 1.5; --ratio is a synonym. Order: trim edges, then crop to ratio, then shrink.
  --focus <pos>     center/centre, left/right/top/bottom, top-left etc., or 0%–100%,0%–100%.                     the position of the crop window within its movable range, default center; requires --crop.
  --trim             trims only fully transparent outer pixels and keeps semi-transparent edges; does not remove backgrounds or trim white borders.
  --help, -h         help. Options, formats and positions are case-insensitive; --name=value works.

Input is a static PNG/JPEG/WebP (detected by file signature); animations are an error, to avoid silently dropping frames.
A directory is read for direct child files only, no recursion, no symlink following; other formats are ignored. Multiple files expanded by the shell also work.
Widths accept px and k (1k=1000); large reductions are scaled in steps. The alpha channel is kept with WebP/PNG.
If a size's encoded result is not smaller than the original file, the original is copied as is and this is reported; dimensions then follow the original (crop/resize not applied).
The original is always kept; the output extension matches the real format. When several sizes fall back to the same original, only one candidate is kept.
Rerun commands in errors are for macOS/Linux shells or Windows PowerShell, and also include a shell-free argv.
Standard output is JSON: per-file original/result dimensions, byte counts, warnings and a pasteable <img srcset sizes>.
Snippet paths are relative to the current directory, and characters such as spaces are URL-encoded; run from the project root and fill in alt to match the content.
Cross-drive output on Windows uses file:/// absolute addresses; for local preview, screenshot checks and deployment, put the images inside the site directory and use relative paths.
Progress and the unescaped HTML snippet go to standard error and can be copied directly; one failure does not stop the batch, errors lists failures with rerun commands, exit code 1.
Requires Node 22+ and a local Chrome/Chromium/Edge (or set CHROME_PATH); no tool is installed automatically.`;
const example = 'node <skill>/scripts/prep-image.mjs image.png --width 960 --out assets/web';
const usage = message => { throw new Error(`${message}\nExample: ${example}\nAll options: node <skill>/scripts/prep-image.mjs --help`); };
export function parseArgs(argv) {
  const end = argv.indexOf('--'), beforeTerminator = end < 0 ? argv : argv.slice(0, end);
  if (!argv.length || beforeTerminator.some(a => /^(--help|-h)$/i.test(a))) return { help: true };
  const opts = {}, inputs = [], aliases = { dir: 'out', output: 'out', 'max-width': 'width', resize: 'width', ratio: 'crop' };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--') { inputs.push(...argv.slice(i + 1)); break; }
    if (!arg.startsWith('-')) { inputs.push(arg); continue; }
    const m = arg.match(/^--([^=]+)(?:=(.*))?$/);
    if (!m) usage(`Unknown option: ${arg}`);
    const key = aliases[m[1].toLowerCase()] ?? m[1].toLowerCase();
    if (!['out', 'width', 'widths', 'sizes', 'format', 'quality', 'crop', 'focus', 'trim'].includes(key)) usage(`Unknown option: ${arg}`);
    if (key in opts) usage(`--${key} given twice; use --widths 480,960,1600 for several widths`);
    if (key === 'trim') { if (m[2] !== undefined) usage('--trim takes no value; use --trim'); opts.trim = true; }
    else { const v = m[2] ?? argv[++i]; if (!v || v.startsWith('--')) usage(`--${key} is missing a value`); opts[key] = v; }
  }
  if (!inputs.length) usage('Missing local image or directory');
  if (opts.width && opts.widths) usage('Use either --width or --widths; use --widths 480,960 for several widths');
  const width = s => {
    const m = s.trim().match(/^(\d+(?:\.\d+)?)\s*(px|k)?$/i), n = m ? Number(m[1]) * (m[2]?.toLowerCase() === 'k' ? 1000 : 1) : NaN;
    if (!Number.isInteger(n) || n < 1 || n > 32768) usage(`Invalid width ${s}; use --width 960px or --widths 480,960,1.6k`);
    return n;
  };
  const widths = [...new Set((opts.widths ?? opts.width ?? '1600').split(/[,\s]+/).filter(Boolean).map(width))].sort((a, b) => a - b);
  if (!widths.length) usage('Width list is empty; use --widths 480,960');
  const format = (opts.format ?? 'webp').toLowerCase().replace(/^jpg$/, 'jpeg');
  if (!['webp', 'png', 'jpeg'].includes(format)) usage('Unsupported format; use --format webp, png or jpeg');
  let quality = 0.82;
  if (opts.quality !== undefined) {
    const s = opts.quality.trim(), n = Number(s.replace(/%$/, ''));
    quality = s.endsWith('%') || n >= 1 ? n / 100 : n;
    if (!Number.isFinite(quality) || quality < .01 || quality > 1) usage('Invalid quality; use --quality 82');
    if (format === 'png') usage('PNG does not use lossy quality; remove --quality, or use --format webp');
  }
  let ratio;
  if (opts.crop !== undefined) {
    const parts = opts.crop.trim().split(/\s*[:/x×]\s*/i);
    if (!parts.every(p => /^\d+(?:\.\d+)?$/.test(p))) usage('Invalid crop ratio; use --crop 16:9');
    ratio = parts.length === 2 ? Number(parts[0]) / Number(parts[1]) : parts.length === 1 ? Number(parts[0]) : NaN;
    if (!Number.isFinite(ratio) || ratio < 1 / 100 || ratio > 100) usage('Invalid crop ratio; use --crop 16:9');
  }
  let focus = [.5, .5];
  if (opts.focus !== undefined) {
    if (!ratio) usage('--focus requires --crop; for example --crop 16:9 --focus right');
    const named = { center: [.5, .5], centre: [.5, .5], left: [0, .5], right: [1, .5], top: [.5, 0], bottom: [.5, 1], 'top-left': [0, 0], 'top-right': [1, 0], 'bottom-left': [0, 1], 'bottom-right': [1, 1] };
    const s = opts.focus.trim().toLowerCase();
    if (named[s]) focus = named[s];
    else if (/^\d+(?:\.\d+)?%\s*,\s*\d+(?:\.\d+)?%$/.test(s)) focus = s.split(',').map(x => Number(x.trim().slice(0, -1)) / 100);
    else usage('Invalid focus; use --focus right or --focus 75%,25%');
    if (focus.some(x => x > 1)) usage('Focus out of range; use --focus 75%,25%');
  }
  return { inputs, out: resolve(opts.out ?? 'web-images'), widths, format, quality, ratio, focus, trim: Boolean(opts.trim), sizes: opts.sizes ?? '100vw' };
}

// Use the same isolated launch/hand-off/cleanup logic as shoot, with a small bounded CDP transport.
export async function canvasBrowser() {
  if (Number(process.versions.node.split('.')[0]) < 22) throw new Error('Node 22+ is required; rerun the original command after installing it');
  const browser = createChrome({ prefix: 'oil-image-', label: 'prep-image' });
  let ws, seq = 0, sessionId, closing = false;
  const pending = new Map();
  const rejectAll = error => { for (const p of pending.values()) { clearTimeout(p.timer); p.no(error); } pending.clear(); };
  const dispose = () => browser.dispose();
  const close = async () => {
    closing = true; rejectAll(new Error('Browser closed'));
    await browser.stop(ws); ws?.close();
    process.off('exit', dispose); process.off('SIGINT', sigint); process.off('SIGTERM', sigterm);
  };
  const sigint = () => { void close().finally(() => process.exit(130)); };
  const sigterm = () => { void close().finally(() => process.exit(143)); };
  process.on('exit', dispose); process.on('SIGINT', sigint); process.on('SIGTERM', sigterm);
  const send = (method, params = {}, targetSession = sessionId) => new Promise((ok, no) => {
    if (ws?.readyState !== WebSocket.OPEN) { no(new Error('Browser connection lost; rerun the original command')); return; }
    const id = ++seq;
    const timer = setTimeout(() => { pending.delete(id); no(new Error(`CDP ${method} took over 90 seconds; rerun the original command later`)); }, 90000);
    pending.set(id, { ok, no, timer });
    try { ws.send(JSON.stringify({ id, method, params, ...(targetSession ? { sessionId: targetSession } : {}) })); }
    catch (error) { clearTimeout(timer); pending.delete(id); no(error); }
  });
  try {
    let url;
    for (let attempt = 0; attempt < 2; attempt++) {
      try { url = await browser.launch(); break; }
      catch (e) { await browser.stop(); if (e.message !== 'timeout' || attempt) throw e; console.error('prep-image: browser start timed out, retrying once'); }
    }
    ws = new WebSocket(url);
    await new Promise((ok, no) => {
      const timer = setTimeout(() => { ws.close(); no(new Error('Timed out connecting to the browser')); }, 30000);
      ws.onopen = () => { clearTimeout(timer); ok(); };
      ws.onerror = ws.onclose = () => { clearTimeout(timer); no(new Error('Failed to connect to the browser')); };
    });
    ws.onmessage = event => {
      const msg = JSON.parse(event.data), p = pending.get(msg.id);
      if (!p) return; pending.delete(msg.id); clearTimeout(p.timer);
      msg.error ? p.no(new Error(msg.error.message)) : p.ok(msg.result);
    };
    ws.onerror = ws.onclose = () => { if (!closing) rejectAll(new Error('Browser connection dropped unexpectedly; rerun the original command')); };
    const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
    ({ sessionId } = await send('Target.attachToTarget', { targetId, flatten: true }));
    return { send, close, async evaluate(expression) {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
      return r.result.value;
    } };
  } catch (error) { await close(); throw error; }
}

function imageType(buf) {
  if (buf.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))) {
    for (let i = 8; i + 12 <= buf.length;) { const n = buf.readUInt32BE(i); if (buf.toString('ascii', i + 4, i + 8) === 'acTL') throw new Error('APNG animation is not handled; provide a static PNG'); i += n + 12; }
    return 'png';
  }
  if (buf[0] === 255 && buf[1] === 216 && buf[2] === 255) return 'jpeg';
  if (buf.toString('ascii', 0, 4) === 'RIFF' && buf.toString('ascii', 8, 12) === 'WEBP') {
    for (let i = 12; i + 8 <= buf.length;) { const n = buf.readUInt32LE(i + 4); if (['ANIM', 'ANMF'].includes(buf.toString('ascii', i, i + 4))) throw new Error('WebP animation is not handled; provide a static WebP'); i += 8 + n + (n % 2); }
    return 'webp';
  }
  throw new Error('Not a static PNG/JPEG/WebP (maybe a download error page or an animation); use a decodable static image');
}

// Executed inside Chrome. Read alpha once; derive all variants from the same decoded original.
export async function renderImage(data, opts) {
  const img = new Image(); img.src = data;
  try { await img.decode(); } catch { throw new Error('Image decoding failed; check that the file is complete, or download it again'); }
  const width = img.naturalWidth, height = img.naturalHeight;
  if (width * height > 40000000 || Math.max(width, height) > 32768) throw new Error('Image exceeds 40 million pixels or 32768 on one side; provide a smaller original first');
  const make = (w, h) => { const c = document.createElement('canvas'); c.width = w; c.height = h; return c; };
  let source = make(width, height), ctx = source.getContext('2d', { willReadFrequently: true }); ctx.drawImage(img, 0, 0);
  const pixels = ctx.getImageData(0, 0, width, height).data;
  let x0 = width, y0 = height, x1 = -1, y1 = -1, alpha = false;
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const a = pixels[(y * width + x) * 4 + 3];
    if (a < 255) alpha = true;
    if (a && opts.trim) { x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y); }
  }
  if (alpha && opts.format === 'jpeg') throw new Error('Image has transparent pixels; rerun with --format webp or --format png');
  if (!opts.trim) { x0 = 0; y0 = 0; x1 = width - 1; y1 = height - 1; }
  else if (x1 < 0) throw new Error('The whole image is fully transparent, so it cannot be trimmed; remove --trim or provide an image with content');
  let w = x1 - x0 + 1, h = y1 - y0 + 1;
  if (opts.ratio) {
    const cw = Math.max(1, Math.min(w, Math.round(h * opts.ratio))), ch = Math.max(1, Math.min(h, Math.round(w / opts.ratio)));
    x0 += Math.round((w - cw) * opts.focus[0]); y0 += Math.round((h - ch) * opts.focus[1]); w = cw; h = ch;
  }
  const cropped = make(w, h); cropped.getContext('2d').drawImage(source, x0, y0, w, h, 0, 0, w, h); source.width = source.height = 1; source = cropped;
  const variants = [];
  for (const tw of [...new Set(opts.widths.map(v => Math.min(v, w)))]) {
    const th = Math.max(1, Math.round(h * tw / w)); let c = source;
    // Halve large reductions before the final high-quality sample to avoid fine-detail aliasing.
    while (c.width > tw * 2) {
      const next = make(Math.max(tw, Math.round(c.width / 2)), Math.max(th, Math.round(c.height / 2)));
      const cx = next.getContext('2d'); cx.imageSmoothingEnabled = true; cx.imageSmoothingQuality = 'high'; cx.drawImage(c, 0, 0, next.width, next.height);
      if (c !== source) c.width = c.height = 1; c = next;
    }
    const dest = make(tw, th), dc = dest.getContext('2d'); dc.imageSmoothingEnabled = true; dc.imageSmoothingQuality = 'high'; dc.drawImage(c, 0, 0, tw, th);
    const url = dest.toDataURL('image/' + opts.format, opts.quality);
    if (!url.startsWith('data:image/' + opts.format + ';')) throw new Error('The browser does not support the target encoding; rerun with --format png');
    variants.push({ width: tw, height: th, data: url.split(',')[1] });
    dest.width = dest.height = 1; if (c !== source) c.width = c.height = 1;
  }
  return { width, height, alpha, crop: { x: x0, y: y0, width: w, height: h }, variants };
}
const htmlEscape = s => String(s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const outputUrl = saved => fileUrl(realpathSync(saved), realpathSync(process.cwd()));
export function fileUrl(p, cwd = process.cwd(), platform = process.platform) {
  const path = platform === 'win32' ? win32 : posix, rel = path.relative(cwd, p);
  if (path.isAbsolute(rel)) return pathToFileURL(p, { windows: platform === 'win32' }).href;
  return rel.split(path.sep).map(x => encodeURIComponent(x).replace(/'/g, '%27')).join('/');
}
function deliver(buf, dir, name, ext) {
  for (let i = 0; i < 10000; i++) {
    const file = join(dir, name + (i ? '-' + i : '') + '.' + ext);
    try { writeFileSync(file, buf, { flag: 'wx' }); return file; }
    catch (e) { if (e.code !== 'EEXIST') throw e; }
  }
  throw new Error('Too many files with the same name; use --out to point at an empty directory');
}
const commandArg = s => "'" + String(s).replace(/'/g, process.platform === 'win32' ? "''" : "'\"'\"'") + "'";
function rerun(file, opts) {
  // JSON carries argv as well, so callers can spawn without shell quoting on every OS.
  const args = [fileURLToPath(import.meta.url), file, '--out', opts.out, '--widths', opts.widths.join(','), '--format', opts.format];
  if (opts.format !== 'png') args.push('--quality', String(opts.quality * 100) + '%');
  if (opts.trim) args.push('--trim'); if (opts.ratio) args.push('--crop', String(opts.ratio), '--focus', opts.focus.map(v => v * 100 + '%').join(','));
  args.push('--sizes', opts.sizes);
  return { argv: [process.execPath, ...args], command: 'node ' + args.map(commandArg).join(' ') };
}
export async function main(argv = process.argv.slice(2)) {
  const opts = parseArgs(argv); if (opts.help) { console.log(HELP); return; }
  fileUrl(opts.out);
  const files = [], errors = [];
  for (const input of opts.inputs) {
    try {
      const p = resolve(input), st = lstatSync(p);
      if (st.isSymbolicLink()) throw new Error('Symlinks are not followed; pass a real local path');
      if (st.isDirectory()) {
        const entries = readdirSync(p, { withFileTypes: true }).filter(e => e.isFile() && /\.(png|jpe?g|webp)$/i.test(e.name)).sort((a, b) => a.name.localeCompare(b.name));
        if (!entries.length) throw new Error('The directory has no static PNG/JPEG/WebP; pass an image file or a directory containing images');
        files.push(...entries.map(e => join(p, e.name)));
      } else if (st.isFile()) files.push(p);
      else throw new Error('Not a regular local file');
    } catch (e) { errors.push({ input, message: e.message, ...rerun(input, opts) }); }
  }
  let browser; const records = [];
  try {
    for (const file of [...new Set(files.map(p => realpathSync(p)))]) {
      try {
        const original = readFileSync(file), type = imageType(original);
        browser ??= await canvasBrowser();
        const rendered = await browser.evaluate(`(${renderImage.toString()})(${JSON.stringify('data:image/' + type + ';base64,' + original.toString('base64'))},${JSON.stringify(opts)})`);
        mkdirSync(opts.out, { recursive: true });
        const outputs = [], warnings = []; let kept;
        if (opts.trim && !rendered.alpha) warnings.push('The image has no transparent pixels, so transparent trimming changed nothing; --trim does not remove an opaque background');
        let variants = rendered.variants;
        const changedCrop = rendered.crop.width !== rendered.width || rendered.crop.height !== rendered.height;
        // A srcset must share one composition; never mix an uncropped fallback with cropped variants.
        if (changedCrop && variants.some(v => Buffer.byteLength(v.data, 'base64') >= original.length)) {
          variants = [variants.find(v => Buffer.byteLength(v.data, 'base64') >= original.length)];
          warnings.push('A cropped size is not smaller than the original; the whole set falls back to the original so srcset does not mix different compositions');
        }
        for (const variant of variants) {
          const encoded = Buffer.from(variant.data, 'base64'), keep = encoded.length >= original.length;
          if (keep && kept) continue;
          const ext = keep ? type.replace('jpeg', 'jpg') : opts.format.replace('jpeg', 'jpg');
          const name = basename(file, extname(file)) + (keep ? '-original' : '-' + variant.width);
          const saved = deliver(keep ? original : encoded, opts.out, name, ext);
          const result = { saved, width: keep ? rendered.width : variant.width, height: keep ? rendered.height : variant.height, bytes: keep ? original.length : encoded.length, keptOriginal: keep };
          outputs.push(result);
          if (keep) { kept = true; warnings.push(`Encoding ${variant.width}×${variant.height} gives ${encoded.length} B, not smaller than the original ${original.length} B; keeping the original, crop/resize not applied`); }
          console.error(`prep-image: ${file} ${rendered.width}×${rendered.height} / ${original.length} B → ${saved} ${result.width}×${result.height} / ${result.bytes} B${keep ? ' (original kept)' : ` (saved ${(100 * (1 - result.bytes / original.length)).toFixed(1)}%)`}`);
        }
        outputs.sort((a, b) => a.width - b.width || a.bytes - b.bytes);
        const candidates = outputs.filter((o, i) => !i || o.width !== outputs[i - 1].width), last = candidates.at(-1);
        const html = `<img src="${htmlEscape(outputUrl(last.saved))}" srcset="${htmlEscape(candidates.map(o => outputUrl(o.saved) + ' ' + o.width + 'w').join(', '))}" sizes="${htmlEscape(opts.sizes)}" width="${last.width}" height="${last.height}" alt="">`;
        records.push({ input: file, original: { width: rendered.width, height: rendered.height, bytes: original.length, alpha: rendered.alpha }, crop: rendered.crop, outputs, warnings, html });
        for (const warning of warnings) console.error('prep-image: ' + warning);
        console.error(html);
      } catch (e) {
        const recovery = e.message.includes('has transparent pixels') ? { ...opts, format: 'webp' } : e.message.includes('fully transparent') ? { ...opts, trim: false } : opts;
        const error = { input: file, message: e.message, ...rerun(file, recovery) }; errors.push(error); console.error(`prep-image: ${file}: ${e.message}\nRerun: ${error.command}`); }
    }
  } finally { await browser?.close(); }
  console.log(JSON.stringify({ files: records, errors }, null, 2));
  for (const e of errors.filter(e => !files.includes(e.input))) console.error(`prep-image: ${e.input}: ${e.message}\nRerun: ${e.command}`);
  if (errors.length) process.exitCode = 1;
}
const real = p => { try { return realpathSync(p); } catch { return resolve(p); } };
if (process.argv[1] && real(process.argv[1]) === real(fileURLToPath(import.meta.url))) {
  main().catch(e => { console.error('prep-image: ' + e.message); process.exitCode = 1; });
}
