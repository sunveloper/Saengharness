// /work page script (docs/work-board.md#page). Served as /work.js under the page's CSP
// (script-src 'self'). Read-only: the only write is POST /api/work/sync. Untrusted text always
// goes through textContent; innerHTML takes only HTML the server ran through ammonia.
'use strict';

const SECRET_KEY = 'saengharness_api_secret';
const THEME_KEY = 'saengharness_work_theme';
const COLLAPSED_KEY = 'saengharness_work_collapsed';
const SPRINT_KEY = 'saengharness_work_sprint';
const FILTERS = ['type', 'person', 'state', 'tag', 'area', 'parent'];

const $ = (sel) => document.querySelector(sel);
const state = {
  tree: [], scope: '', sprint: '', board: null, keyword: '', person: '',
  picked: Object.fromEntries(FILTERS.map((f) => [f, new Set()])),
};

// ── DOM helpers ───────────────────────────────────────────────────
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'style') Object.assign(el.style, v);
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

function hex(color, fallback) {
  const c = String(color || '').replace(/^#/, '');
  return /^[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(c) ? '#' + c.slice(0, 6) : fallback;
}

function hashColor(name) {
  let n = 0;
  for (const ch of String(name)) n = (n * 31 + ch.codePointAt(0)) >>> 0;
  return `hsl(${n % 360}, 45%, 42%)`;
}

function initials(name) {
  const parts = String(name || '').replace(/<[^>]*>/g, '').trim().split(/\s+/).filter(Boolean);
  if (!parts.length) return '?';
  const first = [...parts[0]][0] || '';
  const last = parts.length > 1 ? [...parts[parts.length - 1]][0] || '' : '';
  return (first + last).toUpperCase();
}

function avatar(name, big) {
  return h('span', {
    class: 'avatar' + (big ? ' big' : ''), text: initials(name), title: name || 'Unassigned',
    style: {background: name ? hashColor(name) : 'var(--muted)'},
  });
}

function ago(when) {
  const t = typeof when === 'number' ? when * 1000 : Date.parse(when);
  if (!t) return '';
  const s = Math.max(0, Math.round((Date.now() - t) / 1000));
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

function shortDate(iso) {
  const t = Date.parse(iso || '');
  if (!t) return '';
  return new Date(t).toLocaleDateString('en-GB', {day: 'numeric', month: 'short', timeZone: 'UTC'});
}

function longDate(iso) {
  const t = Date.parse(iso || '');
  return t ? new Date(t).toLocaleString('en-GB', {dateStyle: 'medium', timeStyle: 'short'}) : '';
}

// ── API ───────────────────────────────────────────────────────────
function promptSecret() {
  const s = window.prompt('SAENGHARNESS_API_SECRET (empty = none):', localStorage.getItem(SECRET_KEY) || '');
  if (s !== null) localStorage.setItem(SECRET_KEY, s.trim());
}

function authHeaders(extra) {
  // X-Api-Secret, not Authorization: the browser keeps Authorization for the LAN Basic login.
  return Object.assign({'X-Api-Secret': localStorage.getItem(SECRET_KEY) || ''}, extra);
}

function unauthorized() {
  $('#secretBtn').hidden = false;
  return new Error('401: press Secret and enter SAENGHARNESS_API_SECRET');
}

async function api(path, opts) {
  const headers = authHeaders((opts || {}).headers);
  const res = await fetch(path, Object.assign({}, opts, {headers}));
  if (res.status === 401) throw unauthorized();
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `HTTP ${res.status}`);
  return body;
}

// A binary GET with the secret header (an <img src> cannot send it).
async function apiBlob(path) {
  const res = await fetch(path, {headers: authHeaders()});
  if (res.status === 401) throw unauthorized();
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.blob();
}

// Blob URLs of the open modal's attachment images; revoked when it closes or changes.
let blobUrls = [];
let blobGen = 0;

function revokeBlobs() {
  for (const url of blobUrls) URL.revokeObjectURL(url);
  blobUrls = [];
  blobGen++;
}

// Fills `el` with server-sanitized HTML. With a secret set, each attachment image is fetched
// through apiBlob (X-Api-Secret) and shown as a blob: URL; parsing happens in an inert
// <template>, so no header-less image request leaves first.
function sanitizedHtml(el, html) {
  const tpl = document.createElement('template');
  tpl.innerHTML = html; // sanitized server-side (ammonia, work_board_api::sanitize_html)
  if (localStorage.getItem(SECRET_KEY)) {
    const gen = blobGen;
    for (const img of tpl.content.querySelectorAll('img[src]')) {
      const src = img.getAttribute('src');
      if (!src.startsWith('/api/work/attachments/')) continue;
      img.removeAttribute('src');
      apiBlob(src).then((blob) => {
        const url = URL.createObjectURL(blob);
        if (gen !== blobGen) { URL.revokeObjectURL(url); return; }
        blobUrls.push(url);
        img.src = url;
      }).catch((e) => { img.alt = `attachment unavailable: ${e.message}`; });
    }
  }
  el.replaceChildren(tpl.content);
  return el;
}

function showError(text) {
  const el = $('#syncError');
  el.textContent = text || '';
  el.hidden = !text;
}

// ── Theme ─────────────────────────────────────────────────────────
function applyTheme(t) {
  document.documentElement.setAttribute('data-theme', t);
}
applyTheme(localStorage.getItem(THEME_KEY) || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));
$('#themeBtn').addEventListener('click', () => {
  const t = document.documentElement.getAttribute('data-theme') === 'dark' ? 'light' : 'dark';
  localStorage.setItem(THEME_KEY, t);
  applyTheme(t);
});
$('#secretBtn').addEventListener('click', () => { promptSecret(); loadTree().catch((e) => showError(e.message)); });

// ── Sidebar tree ──────────────────────────────────────────────────
function scopeNode() {
  return state.tree.find((s) => s.scope === state.scope);
}

function renderTree() {
  const tree = $('#tree');
  tree.replaceChildren();
  let team = null;
  for (const s of state.tree) {
    if (s.team !== team) {
      team = s.team;
      tree.append(h('div', {class: 't-team', text: s.team, title: s.team}));
    }
    tree.append(h('div', {class: 't-project', text: s.project, title: s.project}));
    if (s.last_error) tree.append(h('div', {class: 't-error err', text: s.last_error}));
    for (const sp of s.sprints) {
      const active = s.scope === state.scope && sp.iteration_id === state.sprint;
      tree.append(h('a', {
        class: 't-sprint' + (active ? ' active' : ''), href: '#', title: sp.path,
        onclick: (e) => { e.preventDefault(); selectSprint(s.scope, sp.iteration_id); },
      }, sp.label, sp.time_frame === 'current' ? h('span', {class: 'cur', text: 'current'}) : null));
    }
  }
  if (!state.tree.length) tree.append(h('div', {class: 't-project', text: 'Nothing synced yet: press Sync or run !work sync.'}));
  const newest = Math.max(0, ...state.tree.map((s) => s.synced_at || 0));
  $('#syncedAt').textContent = newest ? `synced ${ago(newest)}` : 'never synced';
  const errors = state.tree.filter((s) => s.last_error).map((s) => `${s.scope}: ${s.last_error}`);
  showError(errors.join('\n'));
}

async function loadTree() {
  state.tree = await api('/api/work/tree');
  if (!scopeNode()) {
    const saved = JSON.parse(localStorage.getItem(SPRINT_KEY) || 'null');
    const node = state.tree.find((s) => saved && s.scope === saved.scope) || state.tree[0];
    state.scope = node ? node.scope : '';
    const keep = node && saved && node.sprints.some((sp) => sp.iteration_id === saved.sprint);
    state.sprint = node ? (keep ? saved.sprint : node.default_sprint || '') : '';
  }
  renderTree();
  if (state.scope && state.sprint) await loadBoard();
  else { $('#grid').replaceChildren(); $('#empty').hidden = false; $('#empty').textContent = 'No sprint synced yet.'; }
}

function selectSprint(scope, sprint) {
  state.scope = scope;
  state.sprint = sprint;
  localStorage.setItem(SPRINT_KEY, JSON.stringify({scope, sprint}));
  renderTree();
  loadBoard().catch((e) => showError(e.message));
}

// ── Header ────────────────────────────────────────────────────────
function renderHeader() {
  const b = state.board;
  const node = scopeNode();
  $('#teamName').textContent = b.team || (node ? node.team : 'Taskboard');
  const pick = $('#sprintPick');
  pick.replaceChildren(...(node ? node.sprints : []).map((sp) =>
    h('option', {value: sp.iteration_id, text: sp.label, selected: sp.iteration_id === state.sprint})));
  const sp = b.sprint;
  const range = sp.start_date && sp.finish_date ? `${shortDate(sp.start_date)} - ${shortDate(sp.finish_date)}` : '';
  $('#dates').textContent = range;
  $('#workDays').textContent = sp.time_frame === 'current'
    ? `${sp.work_days_left} work days remaining` : `${sp.work_days} work days`;
  const link = $('#azdoLink');
  link.href = b.taskboard_url || '#';
  link.hidden = !b.taskboard_url;
  const people = new Set();
  for (const c of allCards()) if (c.assigned_name) people.add(c.assigned_name);
  const person = $('#personPick');
  person.replaceChildren(h('option', {value: '', text: 'Person: All'}),
    ...[...people].sort().map((p) => h('option', {value: p, text: p, selected: p === state.person})));
  if (!people.has(state.person)) state.person = '';
}

$('#sprintPick').addEventListener('change', (e) => selectSprint(state.scope, e.target.value));
$('#personPick').addEventListener('change', (e) => { state.person = e.target.value; renderGrid(); });

// ── Filters ───────────────────────────────────────────────────────
function allCards() {
  const out = [];
  for (const r of state.board ? state.board.rows : []) {
    out.push(r.item);
    for (const cell of r.cells) out.push(...cell);
  }
  return out;
}

function tagsOf(card) {
  return String(card.tags || '').split(';').map((t) => t.trim()).filter(Boolean);
}

function valuesOf(card, f) {
  switch (f) {
    case 'type': return [card.type];
    case 'person': return [card.assigned_name || 'Unassigned'];
    case 'state': return [card.state];
    case 'tag': return tagsOf(card);
    case 'area': return [card.area_path || ''];
    case 'parent': return card.parent_id ? [String(card.parent_id)] : [];
  }
  return [];
}

function filterOptions(f) {
  if (f === 'parent') {
    return (state.board ? state.board.rows : []).map((r) => [String(r.item.id), `${r.item.id} ${r.item.title}`]);
  }
  const seen = new Set();
  for (const c of allCards()) for (const v of valuesOf(c, f)) if (v) seen.add(v);
  return [...seen].sort().map((v) => [v, v]);
}

function renderFilters() {
  for (const box of document.querySelectorAll('.fsel')) {
    const f = box.dataset.filter;
    const picked = state.picked[f];
    const opts = filterOptions(f);
    const known = new Set(opts.map(([v]) => v));
    for (const v of [...picked]) if (!known.has(v)) picked.delete(v);
    const list = h('div', {class: 'fopts'}, opts.map(([value, label]) => h('label', {title: label},
      h('input', {type: 'checkbox', checked: picked.has(value), onchange: (e) => {
        if (e.target.checked) picked.add(value); else picked.delete(value);
        renderGrid(); renderChips(box, f, opts);
      }}), label)));
    if (!opts.length) list.append(h('div', {class: 'muted', text: 'none', style: {padding: '4px 10px'}}));
    box.replaceChildren(h('details', {}, h('summary', {text: box.dataset.label + ' v'}), list));
    renderChips(box, f, opts);
  }
}

function renderChips(box, f, opts) {
  for (const old of box.querySelectorAll('.chip')) old.remove();
  const label = new Map(opts);
  for (const v of state.picked[f]) {
    box.append(h('span', {class: 'chip'}, h('span', {text: label.get(v) || v}),
      h('button', {type: 'button', text: 'x', title: 'Remove', onclick: () => {
        state.picked[f].delete(v); renderFilters(); renderGrid();
      }})));
  }
}

function matches(card) {
  if (state.person && card.assigned_name !== state.person) return false;
  const kw = state.keyword.trim().toLowerCase();
  if (kw && !(`${card.id} ${card.title} ${card.tags}`.toLowerCase().includes(kw))) return false;
  for (const f of FILTERS) {
    if (f === 'parent') continue;
    const picked = state.picked[f];
    if (picked.size && !valuesOf(card, f).some((v) => picked.has(v))) return false;
  }
  return true;
}

let keywordTimer = 0;
$('#keyword').addEventListener('input', (e) => {
  clearTimeout(keywordTimer);
  keywordTimer = setTimeout(() => { state.keyword = e.target.value; renderGrid(); }, 150);
});
$('#clearFilters').addEventListener('click', () => {
  state.keyword = ''; state.person = '';
  $('#keyword').value = ''; $('#personPick').value = '';
  for (const f of FILTERS) state.picked[f].clear();
  renderFilters(); renderGrid();
});

// ── Collapse state (per scope + sprint) ──────────────────────────
function collapsedSet() {
  const all = JSON.parse(localStorage.getItem(COLLAPSED_KEY) || '{}');
  return new Set(all[`${state.scope}|${state.sprint}`] || []);
}

function saveCollapsed(set) {
  const all = JSON.parse(localStorage.getItem(COLLAPSED_KEY) || '{}');
  all[`${state.scope}|${state.sprint}`] = [...set];
  localStorage.setItem(COLLAPSED_KEY, JSON.stringify(all));
}

// ── Grid ──────────────────────────────────────────────────────────
function typeInfo(name) {
  return (state.board && state.board.types[name]) || {};
}

function typeIcon(name, types) {
  const t = (types || state.board.types)[name] || {};
  // Icon = server-built data: URL in <img>: an SVG loaded as an image runs no script.
  if (t.icon && String(t.icon).startsWith('data:image/svg+xml;base64,')) {
    return h('img', {class: 'ticon', src: t.icon, alt: '', title: name});
  }
  return h('span', {class: 'ticon', title: name, style: {background: hex(t.color, 'var(--muted)'), borderRadius: '2px'}});
}

function stateColor(typeName, stateName, types) {
  const t = (types || (state.board ? state.board.types : {}))[typeName] || {};
  const s = (t.states || []).find((x) => x.name === stateName);
  return hex(s && s.color, 'var(--muted)');
}

function fmtNum(n) {
  return Number.isInteger(n) ? String(n) : String(Math.round(n * 100) / 100);
}

function cardEl(c) {
  const sum = c.sum === null || c.sum === undefined ? null : h('span', {class: 'sum', text: fmtNum(c.sum)});
  return h('div', {
    class: 'card', style: {borderLeftColor: hex(typeInfo(c.type).color, 'var(--muted)')},
    title: `${c.type} ${c.id}`,
    onclick: (e) => {
      if ((e.ctrlKey || e.metaKey) && c.web_url) { window.open(c.web_url, '_blank', 'noopener'); return; }
      openItem(c.id);
    },
    onauxclick: (e) => { if (e.button === 1 && c.web_url) window.open(c.web_url, '_blank', 'noopener'); },
  },
  h('div', {class: 'top'}, typeIcon(c.type), h('div', {class: 'title'}, h('b', {text: c.id}), c.title)),
  h('span', {class: 'state'}, h('span', {class: 'dot', style: {background: stateColor(c.type, c.state)}}), c.state),
  h('div', {class: 'who'}, avatar(c.assigned_name), h('span', {class: 'name', text: c.assigned_name || 'Unassigned'}), sum));
}

function renderGrid() {
  const b = state.board;
  const grid = $('#grid');
  grid.replaceChildren();
  if (!b) return;
  const cols = `200px repeat(${b.columns.length}, minmax(220px, 1fr))`;
  grid.style.setProperty('--cols', cols);
  const collapsed = collapsedSet();
  const allCollapsed = b.rows.length > 0 && b.rows.every((r) => collapsed.has(r.item.id));
  const toggleAll = h('button', {type: 'button', text: allCollapsed ? 'Expand all' : 'Collapse all', onclick: () => {
    const next = allCollapsed ? new Set() : new Set(b.rows.map((r) => r.item.id));
    saveCollapsed(next); renderGrid();
  }});
  grid.append(h('div', {class: 'ghead'}, h('div', {}, toggleAll),
    b.columns.map((c) => h('div', {title: c.name}, c.name, h('span', {class: 'total', text: fmtNum(c.total)})))));
  const parents = state.picked.parent;
  let shown = 0;
  for (const r of b.rows) {
    if (parents.size && !parents.has(String(r.item.id))) continue;
    const cells = r.cells.map((cell) => cell.filter(matches));
    const visible = cells.reduce((n, cell) => n + cell.length, 0);
    if (!matches(r.item) && !visible) continue;
    shown++;
    const id = r.item.id;
    const flip = () => {
      const set = collapsedSet();
      if (set.has(id)) set.delete(id); else set.add(id);
      saveCollapsed(set); renderGrid();
    };
    if (collapsed.has(id)) {
      grid.append(h('div', {class: 'lane collapsed'}, h('div', {class: 'cline', onclick: flip, title: 'Expand'},
        h('button', {type: 'button', class: 'toggle', text: '>', 'aria-label': 'Expand'}),
        typeIcon(r.item.type), h('span', {class: 'ttl'}, h('b', {text: id + ' '}), r.item.title),
        h('span', {class: 'muted', text: visible ? `(${visible})` : ''}))));
      continue;
    }
    grid.append(h('div', {class: 'lane'},
      h('div', {class: 'pcell'},
        h('button', {type: 'button', class: 'toggle', text: 'v', 'aria-label': 'Collapse', onclick: flip}),
        h('div', {style: {flex: '1', minWidth: '0'}}, cardEl(r.item),
          r.total ? h('div', {class: 'rtotal', text: fmtNum(r.total)}) : null)),
      cells.map((cell) => h('div', {class: 'cell'}, cell.map(cardEl)))));
  }
  const empty = $('#empty');
  empty.hidden = shown > 0;
  empty.textContent = b.rows.length ? 'No card matches the filters.' : 'No card on this sprint.';
}

async function loadBoard() {
  const q = new URLSearchParams({scope: state.scope, sprint: state.sprint});
  state.board = await api(`/api/work/board?${q}`);
  state.sprint = state.board.sprint.iteration_id;
  renderHeader();
  renderFilters();
  renderGrid();
}

// ── Sync ──────────────────────────────────────────────────────────
let syncBefore = null;
let syncDeadline = 0;

function syncStamp(tree) {
  return JSON.stringify(tree.map((s) => [s.scope, s.synced_at, s.last_error]));
}

$('#syncBtn').addEventListener('click', async () => {
  const btn = $('#syncBtn');
  btn.disabled = true;
  showError('');
  try {
    syncBefore = syncStamp(state.tree);
    await api('/api/work/sync', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: '{}'});
    $('#syncedAt').textContent = 'syncing...';
    syncDeadline = Date.now() + 15 * 60 * 1000;
    setTimeout(pollSync, 2000);
  } catch (e) {
    btn.disabled = false;
    showError(e.message);
  }
});

async function pollSync() {
  try {
    const tree = await api('/api/work/tree');
    if (syncStamp(tree) !== syncBefore || Date.now() > syncDeadline) {
      $('#syncBtn').disabled = false;
      await loadTree();
      return;
    }
  } catch (e) {
    showError(e.message);
  }
  setTimeout(pollSync, 2000);
}

// ── Work item modal ───────────────────────────────────────────────
const SKIP_CONTROLS = new Set(['WorkItemLogControl', 'AttachmentsControl', 'DeploymentsControl',
  'DevelopmentControl', 'WorkItemClassificationControl']);

function fieldText(v) {
  if (v === null || v === undefined || v === '') return '';
  if (typeof v === 'object') return v.displayName || v.uniqueName || JSON.stringify(v);
  if (typeof v === 'string' && /^\d{4}-\d{2}-\d{2}T/.test(v)) return longDate(v);
  return String(v);
}

function htmlBox(detail, id) {
  const raw = detail.fields[id];
  if (!detail.html_fields.includes(id) || typeof raw !== 'string' || !raw.trim()) {
    return h('div', {class: 'value muted', text: '–'});
  }
  return sanitizedHtml(h('div', {class: 'html'}), raw);
}

function relationsEl(detail) {
  const groups = [['Parent', (r) => /Hierarchy-Reverse$/.test(r.rel)], ['Child', (r) => /Hierarchy-Forward$/.test(r.rel)],
    ['Related', (r) => /Related$/.test(r.rel)]];
  const out = h('div', {});
  for (const [kind, test] of groups) {
    const rels = detail.relations.filter((r) => r.id && test(r));
    if (!rels.length) continue;
    out.append(h('div', {class: 'rel-kind', text: kind}));
    for (const r of rels) {
      const known = r.title !== null && r.title !== undefined;
      out.append(h('div', {class: 'rel'},
        r.type ? typeIcon(r.type, detail.types) : null,
        h('a', {href: `#item-${r.id}`, text: r.id}),
        h('span', {class: 'ttl', text: known ? r.title : '(not synced)', title: r.title || ''}),
        known ? h('span', {class: 'state'}, h('span', {class: 'dot', style: {background: stateColor(r.type, r.state, detail.types)}}), r.state) : null));
    }
  }
  if (!out.children.length) out.append(h('div', {class: 'muted', text: 'No related work'}));
  return out;
}

function controlEl(detail, c, group) {
  if (c.visible === false || c.isContribution || SKIP_CONTROLS.has(c.controlType)) return null;
  if (c.controlType === 'LinksControl' || group.label === 'Related Work') return relationsEl(detail);
  if (c.controlType === 'HtmlFieldControl') {
    return h('div', {class: 'field'}, group.controls.length > 1 ? h('div', {class: 'label', text: c.label || c.id}) : null, htmlBox(detail, c.id));
  }
  const text = fieldText(detail.fields[c.id]);
  return h('div', {class: 'field'}, h('div', {class: 'label', text: c.label || c.id}),
    h('div', {class: 'value' + (text ? '' : ' muted'), text: text || '–'}));
}

function discussionEl(detail) {
  const wrap = h('div', {class: 'group', id: 'discussion'}, h('h3', {text: 'Discussion'}));
  if (!detail.comments.length) wrap.append(h('div', {class: 'muted', text: 'No comments'}));
  for (const c of detail.comments) {
    const body = sanitizedHtml(h('div', {class: 'html'}), c.html);
    wrap.append(h('div', {class: 'comment'}, avatar(c.author_name, true),
      h('div', {class: 'cbody'}, h('div', {class: 'cmeta'}, h('b', {text: c.author_name}),
        h('span', {text: ago(c.created_date), title: longDate(c.created_date)})), body)));
  }
  return wrap;
}

function layoutPage(layout) {
  const pages = (layout && layout.pages) || [];
  return pages.find((p) => !p.pageType || p.pageType === 'custom') || pages[0] || {sections: []};
}

function renderItem(detail) {
  const hd = detail.header;
  const t = detail.type_info || {};
  detail.types = Object.assign({}, state.board ? state.board.types : {}, {[hd.type]: t});
  const color = hex(t.color, 'var(--muted)');
  const dlg = $('#dlg');
  dlg.style.borderLeftColor = color;
  dlg.style.borderTopColor = color;
  const tags = String(hd.tags || '').split(';').map((x) => x.trim()).filter(Boolean);
  const head = h('div', {class: 'mhead'},
    h('div', {class: 'mcaps'}, typeIcon(hd.type, detail.types), `${hd.type.toUpperCase()} ${hd.id}`),
    h('div', {class: 'mtitle', id: 'mTitle'}, `${hd.id} ${hd.title}`),
    h('div', {class: 'mrow'}, avatar(hd.assigned_name), h('span', {text: hd.assigned_name || 'Unassigned'}),
      h('a', {href: '#discussion', text: `${detail.comments.length || hd.comment_count} Comments`, onclick: (e) => {
        e.preventDefault(); $('#discussion').scrollIntoView({behavior: 'smooth'});
      }}),
      tags.map((x) => h('span', {class: 'pill', text: x})),
      h('span', {class: 'spacer'}),
      h('a', {href: hd.web_url, target: '_blank', rel: 'noopener noreferrer', text: 'Open in Azure DevOps'}),
      h('button', {type: 'button', class: 'icon-btn', text: '⤢', title: 'Expand', onclick: () => dlg.classList.toggle('full')}),
      h('button', {type: 'button', class: 'icon-btn', text: '✕', title: 'Close', onclick: closeItem})));
  const row2 = h('div', {class: 'mrow2'},
    h('div', {}, h('div', {class: 'kv'}, h('span', {class: 'k', text: 'State'}),
      h('span', {class: 'state'}, h('span', {class: 'dot', style: {background: stateColor(hd.type, hd.state, detail.types)}}), h('span', {text: hd.state, style: {color: 'var(--text)'}}))),
      h('div', {class: 'kv'}, h('span', {class: 'k', text: 'Reason'}), h('span', {class: 'v', text: hd.reason || '–'}))),
    h('div', {style: {minWidth: '0'}}, h('div', {class: 'kv'}, h('span', {class: 'k', text: 'Area'}), h('span', {class: 'v', text: hd.area_path, title: hd.area_path})),
      h('div', {class: 'kv'}, h('span', {class: 'k', text: 'Iteration'}), h('span', {class: 'v', text: hd.iteration_path, title: hd.iteration_path}))),
    h('span', {class: 'spacer', style: {flex: '1'}}),
    h('div', {class: 'muted', text: `Updated by ${hd.changed_by || '?'}: ${longDate(hd.changed_date)}`}));
  const sections = (layoutPage(detail.layout).sections || []).filter((s) => (s.groups || []).length);
  const body = h('div', {class: 'mbody'});
  body.style.setProperty('--mcols', sections.length >= 3 ? '2fr 1fr 1fr' : sections.length === 2 ? '2fr 1fr' : '1fr');
  sections.forEach((s, i) => {
    const col = h('div', {style: {minWidth: '0'}});
    for (const g of s.groups) {
      if (g.visible === false || g.isContribution) continue;
      const controls = (g.controls || []).map((c) => controlEl(detail, c, g)).filter(Boolean);
      if (!controls.length && g.label !== 'Related Work') continue;
      col.append(h('div', {class: 'group'}, h('h3', {text: g.label || ''}), controls.length ? controls : relationsEl(detail)));
    }
    if (i === 0) col.append(discussionEl(detail));
    body.append(col);
  });
  if (!sections.length) body.append(discussionEl(detail));
  dlg.replaceChildren(head, row2, body);
}

async function openItem(id) {
  if (location.hash !== `#item-${id}`) { location.hash = `item-${id}`; return; }
  revokeBlobs();
  const modal = $('#modal');
  const dlg = $('#dlg');
  dlg.replaceChildren(h('div', {class: 'mhead muted', text: 'Loading...'}));
  modal.hidden = false;
  try {
    renderItem(await api(`/api/work/items/${encodeURIComponent(id)}`));
  } catch (e) {
    dlg.replaceChildren(h('div', {class: 'mhead'}, h('div', {class: 'err', text: e.message}),
      h('button', {type: 'button', text: 'Close', onclick: closeItem})));
  }
}

function closeItem() {
  revokeBlobs();
  $('#modal').hidden = true;
  if (location.hash.startsWith('#item-')) history.replaceState(null, '', location.pathname + location.search);
}

function fromHash() {
  const m = /^#item-(\d+)$/.exec(location.hash);
  if (m) openItem(Number(m[1])); else $('#modal').hidden = true;
}

window.addEventListener('hashchange', fromHash);
$('#modal').addEventListener('click', (e) => { if (e.target.id === 'modal') closeItem(); });
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !$('#modal').hidden) closeItem();
});

// ── Boot ──────────────────────────────────────────────────────────
loadTree().catch((e) => { showError(e.message); $('#empty').textContent = e.message; }).finally(fromHash);
