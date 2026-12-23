// oxid-qr2 — Panel dock in vanilla JS (no dependencies).
//
// Takes every <section data-panel="id" data-title="…" data-zone="left|center|right|bottom">
// and gives it a header with dragging (drag & drop between zones), a "move to"
// menu (the accessible alternative to dragging), maximize (Esc to go back) and
// close: a closed panel leaves its room to the others, and the caller offers a
// way to bring it back (js/footer.js, with `list`, `open` and `close`). There are
// draggable splitters between zones and between panels. The state (order,
// sizes, closed) is kept by the caller (`saved`, `onSave`).
//
// This file knows nothing about the simulator: it only arranges boxes.
(function () {
  'use strict';
  const ZONES = ['left', 'center', 'right', 'bottom'];
  const ZONE_LABEL = { left: 'Left', center: 'Center', right: 'Right', bottom: 'Bottom' };
  const narrow = window.matchMedia('(max-width: 900px)');

  const dock = { root: null, saved: null, onSave: () => {}, panels: {}, zones: {}, splits: {}, state: null, dragId: null, marker: null, narrowOpen: [], onChange: null, hidden: {}, wide: {} };

  // ── State ─────────────────────────────────────────────────────────────
  function defaults() {
    const zones = { left: [], center: [], right: [], bottom: [] }, weight = {}, closedNarrow = {};
    for (const [id, p] of Object.entries(dock.panels)) {
      zones[p.home].push(id);
      weight[id] = p.weight;
      // On narrow screens everything starts closed except the essentials.
      if (!dock.narrowOpen.includes(id)) closedNarrow[id] = true;
    }
    return { v: 1, zones, weight, size: { left: 0.31, right: 0.27, bottom: 230 }, closed: {}, closedNarrow };
  }

  function load() {
    const base = defaults();
    let saved = null;
    saved = dock.saved;
    if (!saved || saved.v !== 1 || !saved.zones || typeof saved.zones !== 'object') return base;
    // Validate: every known panel exactly once; unknown ones are dropped.
    const seen = new Set(), zones = { left: [], center: [], right: [], bottom: [] };
    for (const z of ZONES) {
      for (const id of Array.isArray(saved.zones[z]) ? saved.zones[z] : []) {
        if (dock.panels[id] && !seen.has(id)) { seen.add(id); zones[z].push(id); }
      }
    }
    for (const id of Object.keys(dock.panels)) if (!seen.has(id)) zones[dock.panels[id].home].push(id);
    const num = (v, lo, hi, d) => (typeof v === 'number' && isFinite(v) ? Math.min(hi, Math.max(lo, v)) : d);
    const size = saved.size || {};
    const weight = {};
    for (const id of Object.keys(dock.panels)) weight[id] = num((saved.weight || {})[id], 0.05, 20, base.weight[id]);
    return {
      v: 1, zones, weight,
      size: { left: num(size.left, 0.1, 0.7, base.size.left), right: num(size.right, 0.1, 0.7, base.size.right), bottom: num(size.bottom, 60, 2000, base.size.bottom) },
      // `collapsed` is what it was called when a panel left its header behind.
      closed: { ...(saved.closed || saved.collapsed || {}) },
      closedNarrow: { ...base.closedNarrow, ...(saved.closedNarrow || saved.collapsedNarrow || {}) },
    };
  }

  function save() {
    dock.onSave(dock.state);
  }
  const closedMap = () => (narrow.matches ? dock.state.closedNarrow : dock.state.closed);
  const isClosed = (id) => !!closedMap()[id];
  const zoneOf = (id) => ZONES.find((z) => dock.state.zones[z].includes(id));

  // ── Construction ──────────────────────────────────────────────────────
  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  function buildPanel(section) {
    const id = section.dataset.panel;
    section.classList.add('panel');
    const head = el('div', 'panel-head');
    const title = el('span', 'panel-title', section.dataset.title || id);
    title.setAttribute('role', 'heading'); title.setAttribute('aria-level', '2');
    section.setAttribute('aria-label', title.textContent);
    head.append(title);
    const tools = section.querySelector(':scope > .panel-tools');
    if (tools) head.append(tools);
    const btns = el('div', 'panel-btns');
    const mk = (cls, label, glyph, fn) => {
      const b = el('button', cls, glyph);
      b.type = 'button'; b.title = label; b.setAttribute('aria-label', `${label}: ${title.textContent}`);
      b.addEventListener('click', (ev) => { ev.stopPropagation(); fn(b); });
      btns.append(b);
      return b;
    };
    mk('btn-move', 'Move to another zone', '⇄', (b) => toggleMoveMenu(id, b));
    mk('btn-max', 'Maximize (Esc to go back)', '⤢', () => toggleMax(id));
    mk('btn-close', 'Close (bring it back from Panels, below)', '✕', () => setClosed(id, true));
    head.append(btns);
    section.prepend(head);

    // Dragging: only from the empty part of the header, not from its controls.
    head.addEventListener('pointerdown', (ev) => { head.draggable = !ev.target.closest('button, select, input, label, a'); });
    head.addEventListener('dragstart', (ev) => {
      if (section.classList.contains('maximized')) return ev.preventDefault();
      dock.dragId = id;
      ev.dataTransfer.effectAllowed = 'move';
      ev.dataTransfer.setData('text/plain', id);
      dock.root.classList.add('dragging');
      section.classList.add('drag-source');
    });
    head.addEventListener('dragend', endDrag);
    head.addEventListener('dblclick', (ev) => { if (!ev.target.closest('button, select, input, label')) toggleMax(id); });

    dock.panels[id] = { el: section, head, title, name: title.textContent, home: ZONES.includes(section.dataset.zone) ? section.dataset.zone : 'center', weight: +section.dataset.weight || 1 };
  }

  function buildSkeleton() {
    const row = el('div', 'dock-row');
    for (const z of ZONES) {
      const zone = el('div', 'zone');
      zone.dataset.zone = z;
      zone.addEventListener('dragover', (ev) => onDragOver(ev, z));
      zone.addEventListener('dragleave', (ev) => { if (!zone.contains(ev.relatedTarget)) clearDropHint(); });
      zone.addEventListener('drop', (ev) => onDrop(ev, z));
      dock.zones[z] = zone;
    }
    const split = (name, cls) => {
      const s = el('div', `split ${cls}`);
      s.setAttribute('role', 'separator');
      s.addEventListener('pointerdown', (ev) => startZoneResize(ev, name, s));
      dock.splits[name] = s;
      return s;
    };
    row.append(dock.zones.left, split('left', 'v'), dock.zones.center, split('right', 'v'), dock.zones.right);
    dock.root.append(row, split('bottom', 'h'), dock.zones.bottom);
    dock.limbo = el('div');
    dock.limbo.hidden = true;
    dock.root.append(dock.limbo);
    dock.row = row;
    dock.blank = el('div', 'dock-blank', 'Every panel is closed.');
    const all = el('button', 'primary', 'Show the panels');
    all.type = 'button'; all.addEventListener('click', openAll);
    dock.blank.append(all);
    dock.root.prepend(dock.blank);
  }

  // ── Render ────────────────────────────────────────────────────────────
  /** On narrow screens everything is one column: first what you look at
   *  (qubits and circuit), then the editor. Only the centre zone moves. */
  function orderZones() {
    const row = dock.zones.center.parentElement, first = row.firstElementChild === dock.zones.center;
    if (narrow.matches && !first) row.prepend(dock.zones.center);
    else if (!narrow.matches && first) row.insertBefore(dock.zones.center, dock.splits.right);
  }

  /** A panel that shows twice as much for now takes more of the width, without touching the saved size. */
  function roomFor(z, busy) {
    const most = busy.left && busy.right && busy.center ? 0.5 : 1;
    return Math.max(0, ...Object.entries(dock.wide).filter(([id]) => zoneOf(id) === z && !isClosed(id) && !dock.hidden[id]).map(([, size]) => Math.min(size, most)));
  }

  // Weights are relative, and flexbox leaves room unused when they add up to less than 1.
  const grow = (id) => 20 * dock.state.weight[id];

  function render() {
    const st = dock.state, busy = {};
    orderZones();
    for (const z of ZONES) {
      // Hidden panels (no content, or outside the view mode) take no space.
      const zone = dock.zones[z], ids = st.zones[z].filter((id) => !dock.hidden[id]);
      const column = z !== 'bottom';
      // Desired list: panels with a splitter between every two open neighbours.
      // The closed ones stay in their place, out of sight.
      const wanted = [];
      let before = null;
      for (const id of ids) {
        const p = dock.panels[id], closed = isClosed(id), left = before;
        p.el.classList.toggle('closed', closed);
        p.el.style.flexGrow = grow(id);
        if (!closed && left) {
          const s = el('div', `split psplit ${column ? 'h' : 'v'}`);
          s.setAttribute('role', 'separator');
          s.addEventListener('pointerdown', (ev) => startPanelResize(ev, s, left, id, column));
          wanted.push(s);
        }
        if (!closed) before = id;
        wanted.push(p.el);
      }
      // Synchronize without re-inserting panels that are already in place: moving
      // an <iframe> in the DOM reloads it, which would restart the program's panel.
      // Hidden ones stay in the document (in an invisible store), so the rest of
      // the application still finds them by id.
      for (const id of st.zones[z]) if (dock.hidden[id] && dock.panels[id].el.parentElement !== dock.limbo) dock.limbo.append(dock.panels[id].el);
      for (const child of [...zone.children]) if (!ids.some((id) => dock.panels[id].el === child)) child.remove();
      wanted.forEach((node, i) => { if (zone.children[i] !== node) zone.insertBefore(node, zone.children[i] || null); });

      busy[z] = before !== null;
      zone.classList.toggle('empty', !busy[z]);
    }
    // What is open takes all the room: without a centre a side grows, and
    // without anything above, the bottom does.
    const grows = busy.center ? 'center' : busy.left ? 'left' : 'right', row = busy.left || busy.center || busy.right;
    for (const z of ['left', 'right']) dock.zones[z].style.flex = z === grows ? '1 1 0' : `0 0 ${(Math.max(st.size[z], roomFor(z, busy)) * 100).toFixed(2)}%`;
    dock.zones.bottom.style.flex = row ? `0 0 ${Math.round(st.size.bottom)}px` : '1 1 0';
    dock.row.classList.toggle('off', !row);
    dock.blank.hidden = row || busy.bottom;
    dock.splits.left.classList.toggle('off', !busy.left || !busy.center);
    dock.splits.right.classList.toggle('off', !busy.right || !(busy.left || busy.center));
    dock.splits.bottom.classList.toggle('off', !busy.bottom || !row);
    save();
    if (dock.onChange) dock.onChange();
  }

  // ── Actions ───────────────────────────────────────────────────────────
  const unmaximize = () => document.querySelectorAll('.panel.maximized').forEach((e) => e.classList.remove('maximized'));
  function setClosed(id, value) {
    if (!dock.panels[id]) return;
    // Whatever is opened must be seen, even if it was open: nothing stays maximized on top of it.
    if (isClosed(id) !== value || !dock.panels[id].el.classList.contains('maximized')) unmaximize();
    if (isClosed(id) === value) return;
    closedMap()[id] = value;
    render();
  }
  function openAll() {
    unmaximize();
    for (const id of Object.keys(dock.panels)) closedMap()[id] = false;
    render();
  }

  function toggleMax(id) {
    const p = dock.panels[id];
    const on = !p.el.classList.contains('maximized');
    unmaximize();
    if (on) {
      setClosed(id, false);
      p.el.classList.add('maximized');
    }
  }

  function move(id, zone, index) {
    const st = dock.state, from = zoneOf(id);
    let at = index == null ? st.zones[zone].length : index;
    const old = st.zones[from].indexOf(id);
    if (from === zone && old < at) at--;
    st.zones[from].splice(old, 1);
    st.zones[zone].splice(Math.max(0, Math.min(at, st.zones[zone].length)), 0, id);
    render();
  }

  function toggleMoveMenu(id, button) {
    const open = document.querySelector(`.move-menu[data-for="${id}"]`);
    document.querySelectorAll('.move-menu').forEach((m) => m.remove());
    if (open) return;
    const menu = el('div', 'move-menu');
    for (const z of ZONES) {
      if (z === zoneOf(id)) continue;
      const b = el('button', '', `→ ${ZONE_LABEL[z]}`);
      b.type = 'button';
      b.addEventListener('click', (ev) => { ev.stopPropagation(); menu.remove(); move(id, z); });
      menu.append(b);
    }
    // On <body> with a fixed position: the panel clips its content (overflow).
    menu.dataset.for = id;
    document.body.append(menu);
    const r = button.getBoundingClientRect();
    menu.style.left = `${Math.max(4, Math.min(window.innerWidth - menu.offsetWidth - 4, r.right - menu.offsetWidth))}px`;
    menu.style.top = `${Math.min(window.innerHeight - menu.offsetHeight - 4, r.bottom + 2)}px`;
    setTimeout(() => document.addEventListener('click', () => menu.remove(), { once: true }), 0);
  }

  // ── Drag & drop between zones ─────────────────────────────────────────
  function dropIndex(ev, z) {
    const column = z !== 'bottom' || narrow.matches;
    const els = dock.state.zones[z].map((id) => dock.panels[id].el);
    for (let i = 0; i < els.length; i++) {
      const r = els[i].getBoundingClientRect();
      if ((column ? ev.clientY : ev.clientX) < (column ? r.top + r.height / 2 : r.left + r.width / 2)) return i;
    }
    return els.length;
  }
  function onDragOver(ev, z) {
    if (!dock.dragId) return;
    ev.preventDefault();
    ev.dataTransfer.dropEffect = 'move';
    const zone = dock.zones[z], i = dropIndex(ev, z);
    if (!dock.marker) dock.marker = el('div', 'drop-marker');
    const before = i < dock.state.zones[z].length ? dock.panels[dock.state.zones[z][i]].el : null;
    if (dock.marker.parentElement !== zone || dock.marker.nextElementSibling !== before) zone.insertBefore(dock.marker, before);
    for (const other of ZONES) dock.zones[other].classList.toggle('drop-target', other === z);
  }
  function clearDropHint() {
    if (dock.marker) dock.marker.remove();
    for (const z of ZONES) dock.zones[z].classList.remove('drop-target');
  }
  function onDrop(ev, z) {
    if (!dock.dragId) return;
    ev.preventDefault();
    const id = dock.dragId, i = dropIndex(ev, z);
    endDrag();
    move(id, z, i);
  }
  function endDrag() {
    clearDropHint();
    dock.root.classList.remove('dragging');
    document.querySelectorAll('.drag-source').forEach((e) => e.classList.remove('drag-source'));
    dock.dragId = null;
  }

  // ── Splitters ─────────────────────────────────────────────────────────
  function trackPointer(ev, handle, onMove) {
    ev.preventDefault();
    handle.setPointerCapture(ev.pointerId);
    handle.classList.add('active');
    // While dragging, iframes must not swallow the pointer events.
    document.body.style.userSelect = 'none';
    document.querySelectorAll('iframe').forEach((f) => (f.style.pointerEvents = 'none'));
    const move = (e) => onMove(e);
    const up = () => {
      handle.removeEventListener('pointermove', move);
      handle.classList.remove('active');
      document.body.style.userSelect = '';
      document.querySelectorAll('iframe').forEach((f) => (f.style.pointerEvents = ''));
      render();
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up, { once: true });
    handle.addEventListener('pointercancel', up, { once: true });
  }

  function startZoneResize(ev, name, handle) {
    const st = dock.state;
    // The user knows better how wide it should be.
    for (const id of Object.keys(dock.wide)) if (zoneOf(id) === name) delete dock.wide[id];
    trackPointer(ev, handle, (e) => {
      const r = dock.root.getBoundingClientRect();
      if (name === 'left') st.size.left = Math.min(0.7, Math.max(0.1, (e.clientX - r.left) / r.width));
      if (name === 'right') st.size.right = Math.min(0.7, Math.max(0.1, (r.right - e.clientX) / r.width));
      if (name === 'bottom') st.size.bottom = Math.min(r.height - 120, Math.max(60, r.bottom - e.clientY));
      if (name === 'bottom') dock.zones.bottom.style.flex = `0 0 ${Math.round(st.size.bottom)}px`;
      else dock.zones[name].style.flex = `0 0 ${(st.size[name] * 100).toFixed(2)}%`;
    });
  }

  function startPanelResize(ev, handle, idA, idB, column) {
    const a = dock.panels[idA].el, b = dock.panels[idB].el, st = dock.state;
    const a0 = column ? a.offsetHeight : a.offsetWidth, b0 = column ? b.offsetHeight : b.offsetWidth;
    const total = a0 + b0, weights = st.weight[idA] + st.weight[idB];
    const start = column ? ev.clientY : ev.clientX;
    trackPointer(ev, handle, (e) => {
      const size = Math.min(total - 40, Math.max(40, a0 + (column ? e.clientY : e.clientX) - start));
      st.weight[idA] = Math.max(0.05, weights * size / total);
      st.weight[idB] = Math.max(0.05, weights - st.weight[idA]);
      a.style.flexGrow = grow(idA);
      b.style.flexGrow = grow(idB);
    });
  }

  // ── Public API ────────────────────────────────────────────────────────
  window.Dock = {
    /** `store`: container with the <section data-panel>; `narrowOpen`: ids that stay open on narrow screens. */
    init({ root, store, saved = null, onSave = () => {}, narrowOpen = [], onChange = null }) {
      Object.assign(dock, { root, saved, onSave, narrowOpen, onChange });
      store.querySelectorAll(':scope > section[data-panel]').forEach(buildPanel);
      buildSkeleton();
      dock.state = load();
      render();
      store.remove();
      narrow.addEventListener('change', render);
      document.addEventListener('keydown', (ev) => {
        if (ev.key !== 'Escape') return;
        document.querySelectorAll('.panel.maximized').forEach((e) => e.classList.remove('maximized'));
        document.querySelectorAll('.move-menu').forEach((m) => m.remove());
      });
    },
    /** Back to the original arrangement. */
    reset() {
      document.querySelectorAll('.panel.maximized').forEach((e) => e.classList.remove('maximized'));
      dock.state = defaults();
      render();
    },
    open: (id) => setClosed(id, false),
    close: (id) => setClosed(id, true),
    openAll,
    isOpen: (id) => !!dock.panels[id] && !isClosed(id) && !dock.hidden[id],
    /** Every panel, in order: `hidden` ones do not exist for now. */
    list: () => ZONES.flatMap((z) => dock.state.zones[z]).map((id) => ({ id, title: dock.panels[id].name, open: window.Dock.isOpen(id), hidden: !!dock.hidden[id] })),
    /** Takes a panel out of view (or brings it back) without touching the saved arrangement. */
    setHidden(id, value) {
      if (!dock.panels[id] || !!dock.hidden[id] === !!value) return;
      dock.hidden[id] = !!value;
      if (value) dock.panels[id].el.classList.remove('maximized');
      render();
    },
    /** The panel asks for at least this part of the width (0: no more than usual). */
    widen(id, size) {
      if ((dock.wide[id] || 0) === size) return;
      if (size) dock.wide[id] = size; else delete dock.wide[id];
      render();
    },
    setTitle(id, text) { if (dock.panels[id]) dock.panels[id].title.textContent = text; },
  };
})();
