// oxid-qr2 — Dock de paneles en JS vanilla (sin dependencias).
//
// Toma cada <section data-panel="id" data-title="…" data-zone="left|center|right|bottom">
// y le agrega un encabezado con: arrastre (drag & drop entre zonas), menú
// «mover a» (alternativa accesible al arrastre), colapsar y maximizar (Esc
// para volver). Entre zonas y entre paneles hay divisores arrastrables. Todo
// el estado (orden, tamaños, colapsados) se guarda en localStorage.
//
// Este archivo no sabe nada del simulador: sólo acomoda cajas.
(function () {
  'use strict';
  const ZONES = ['left', 'center', 'right', 'bottom'];
  const ZONE_LABEL = { left: 'Left', center: 'Center', right: 'Right', bottom: 'Bottom' };
  const narrow = window.matchMedia('(max-width: 900px)');

  const dock = { root: null, key: '', panels: {}, zones: {}, splits: {}, state: null, dragId: null, marker: null, narrowOpen: [], onChange: null, hidden: {} };

  // ── Estado ────────────────────────────────────────────────────────────
  function defaults() {
    const zones = { left: [], center: [], right: [], bottom: [] }, weight = {}, collapsedNarrow = {};
    for (const [id, p] of Object.entries(dock.panels)) {
      zones[p.home].push(id);
      weight[id] = p.weight;
      // En pantallas angostas todo arranca colapsado salvo lo esencial.
      if (!dock.narrowOpen.includes(id)) collapsedNarrow[id] = true;
    }
    return { v: 1, zones, weight, size: { left: 0.31, right: 0.27, bottom: 230 }, collapsed: {}, collapsedNarrow };
  }

  function load() {
    const base = defaults();
    let saved = null;
    try { saved = JSON.parse(localStorage.getItem(dock.key) || 'null'); } catch { /* estado corrupto: se ignora */ }
    if (!saved || saved.v !== 1 || typeof saved.zones !== 'object') return base;
    // Validar: cada panel conocido exactamente una vez; los desconocidos se descartan.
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
      collapsed: { ...(saved.collapsed || {}) },
      collapsedNarrow: { ...base.collapsedNarrow, ...(saved.collapsedNarrow || {}) },
    };
  }

  function save() {
    try { localStorage.setItem(dock.key, JSON.stringify(dock.state)); } catch { /* sin almacenamiento: no se persiste */ }
  }
  const collapsedMap = () => (narrow.matches ? dock.state.collapsedNarrow : dock.state.collapsed);
  const isCollapsed = (id) => !!collapsedMap()[id];
  const zoneOf = (id) => ZONES.find((z) => dock.state.zones[z].includes(id));

  // ── Construcción ──────────────────────────────────────────────────────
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
    const bCol = mk('btn-collapse', 'Collapse / expand', '▾', () => setCollapsed(id, !isCollapsed(id)));
    mk('btn-max', 'Maximize (Esc to go back)', '⤢', () => toggleMax(id));
    head.append(btns);
    section.prepend(head);

    // Arrastre: sólo desde el encabezado "vacío", no desde sus controles.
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

    dock.panels[id] = { el: section, head, title, bCol, home: ZONES.includes(section.dataset.zone) ? section.dataset.zone : 'center', weight: +section.dataset.weight || 1 };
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
  }

  // ── Render ────────────────────────────────────────────────────────────
  /** En pantallas angostas todo va en una columna: primero lo que se mira
   *  (qubits y circuito), después el editor. Se mueve sólo la zona central. */
  function orderZones() {
    const row = dock.zones.center.parentElement, first = row.firstElementChild === dock.zones.center;
    if (narrow.matches && !first) row.prepend(dock.zones.center);
    else if (!narrow.matches && first) row.insertBefore(dock.zones.center, dock.splits.right);
  }

  function render() {
    const st = dock.state;
    orderZones();
    for (const z of ZONES) {
      // Los paneles ocultos (sin contenido, o fuera del modo de vista) no ocupan lugar.
      const zone = dock.zones[z], ids = st.zones[z].filter((id) => !dock.hidden[id]);
      const column = z !== 'bottom';
      // Lista deseada: paneles con un divisor entre cada par de vecinos expandidos.
      const wanted = [];
      ids.forEach((id, i) => {
        const p = dock.panels[id];
        const collapsed = isCollapsed(id);
        p.el.classList.toggle('collapsed', collapsed);
        p.el.style.flexGrow = st.weight[id];
        p.bCol.textContent = collapsed ? '▸' : '▾';
        p.bCol.setAttribute('aria-expanded', String(!collapsed));
        if (i > 0) {
          const s = el('div', `split psplit ${column ? 'h' : 'v'}`);
          s.setAttribute('role', 'separator');
          if (collapsed || isCollapsed(ids[i - 1])) s.classList.add('off');
          s.addEventListener('pointerdown', (ev) => startPanelResize(ev, s, ids[i - 1], id, column));
          wanted.push(s);
        }
        wanted.push(p.el);
      });
      // Sincronizar sin re-insertar los paneles que ya están en su lugar: mover
      // un <iframe> en el DOM lo recarga, y eso reiniciaría el panel del programa.
      // Los ocultos siguen en el documento (en un depósito invisible): el resto de la
      // aplicación los sigue encontrando por id.
      for (const id of st.zones[z]) if (dock.hidden[id] && dock.panels[id].el.parentElement !== dock.limbo) dock.limbo.append(dock.panels[id].el);
      for (const child of [...zone.children]) if (!ids.some((id) => dock.panels[id].el === child)) child.remove();
      wanted.forEach((node, i) => { if (zone.children[i] !== node) zone.insertBefore(node, zone.children[i] || null); });

      const allCollapsed = ids.length > 0 && ids.every(isCollapsed);
      zone.classList.toggle('empty', ids.length === 0);
      zone.classList.toggle('rail', allCollapsed && (z === 'left' || z === 'right'));
      if (z === 'left' || z === 'right') zone.style.flex = `0 0 ${(st.size[z] * 100).toFixed(2)}%`;
      if (z === 'bottom') zone.style.flex = allCollapsed ? '0 0 auto' : `0 0 ${Math.round(st.size.bottom)}px`;
      if (z !== 'center') dock.splits[z].classList.toggle('off', ids.length === 0 || allCollapsed);
    }
    save();
  }

  // ── Acciones ──────────────────────────────────────────────────────────
  function setCollapsed(id, value) {
    if (!dock.panels[id] || isCollapsed(id) === value) return;
    collapsedMap()[id] = value;
    if (value) dock.panels[id].el.classList.remove('maximized');
    render();
    if (dock.onChange) dock.onChange(id, { collapsed: value });
  }

  function toggleMax(id) {
    const p = dock.panels[id];
    const on = !p.el.classList.contains('maximized');
    document.querySelectorAll('.panel.maximized').forEach((e) => e.classList.remove('maximized'));
    if (on) {
      if (isCollapsed(id)) setCollapsed(id, false);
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
    // Va sobre <body> y con posición fija: el panel recorta su contenido (overflow).
    menu.dataset.for = id;
    document.body.append(menu);
    const r = button.getBoundingClientRect();
    menu.style.left = `${Math.max(4, Math.min(window.innerWidth - menu.offsetWidth - 4, r.right - menu.offsetWidth))}px`;
    menu.style.top = `${Math.min(window.innerHeight - menu.offsetHeight - 4, r.bottom + 2)}px`;
    setTimeout(() => document.addEventListener('click', () => menu.remove(), { once: true }), 0);
  }

  // ── Drag & drop entre zonas ───────────────────────────────────────────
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

  // ── Divisores ─────────────────────────────────────────────────────────
  function trackPointer(ev, handle, onMove) {
    ev.preventDefault();
    handle.setPointerCapture(ev.pointerId);
    handle.classList.add('active');
    // Mientras se arrastra, los iframes no deben tragarse los eventos del puntero.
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
      a.style.flexGrow = st.weight[idA];
      b.style.flexGrow = st.weight[idB];
    });
  }

  // ── API pública ───────────────────────────────────────────────────────
  window.Dock = {
    /** `store`: contenedor con las <section data-panel>; `narrowOpen`: ids que quedan abiertos en pantallas angostas. */
    init({ root, store, storageKey, narrowOpen = [], onChange = null }) {
      Object.assign(dock, { root, key: storageKey, narrowOpen, onChange });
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
    /** Vuelve a la disposición original y olvida lo guardado. */
    reset() {
      document.querySelectorAll('.panel.maximized').forEach((e) => e.classList.remove('maximized'));
      dock.state = defaults();
      render();
    },
    collapse: setCollapsed,
    isCollapsed,
    /** Saca (o devuelve) un panel de la vista sin tocar la disposición guardada. */
    setHidden(id, value) {
      if (!dock.panels[id] || !!dock.hidden[id] === !!value) return;
      dock.hidden[id] = !!value;
      if (value) dock.panels[id].el.classList.remove('maximized');
      render();
    },
    isHidden: (id) => !!dock.hidden[id],
    setTitle(id, text) { if (dock.panels[id]) dock.panels[id].title.textContent = text; },
  };
})();
