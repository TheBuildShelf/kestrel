// Kestrel UI shell. Vanilla JS, no framework, no innerHTML: every node is built with textContent,
// so page titles / URLs from the web can never become markup. The only channel to the native side is
// window.ipc.postMessage with the closed command set validated in src/ipc.rs.
(function () {
  'use strict';
  var $ = function (s) { return document.querySelector(s); };
  var post = function (o) { try { window.ipc.postMessage(JSON.stringify(o)); } catch (e) { /* not hosted */ } };

  var S = { tabs: [], active: 0, settings: {}, fullscreen: false };
  var downloads = [];
  var dlSeen = false;      // first snapshot after startup must not toast old items
  var perms = [];
  var view = null;          // 'settings' | 'history' | 'bookmarks' | 'downloads' | 'meter' | null
  var viewTimer = 0;
  var menuOpen = null;      // 'menu' | 'ctx' | 'shield' | 'sug' | null
  var overlaySent = false;
  var filterStatus = '';
  var info = { version: '', webview2: '' };
  var sug = { id: 0, items: [], sel: -1, raw: '' };
  var findOpen = false;
  var permQueue = [];

  // ---------------------------------------------------------------- tiny DOM helper
  function h(tag, props, kids) {
    var e = document.createElement(tag);
    if (props) {
      for (var k in props) {
        var v = props[k];
        if (k === 'class') e.className = v;
        else if (k === 'text') e.textContent = v;
        else if (k.slice(0, 2) === 'on') e.addEventListener(k.slice(2), v);
        else if (v === true) e.setAttribute(k, '');
        else if (v !== false && v != null) e.setAttribute(k, v);
      }
    }
    (kids || []).forEach(function (c) { if (c != null) e.appendChild(typeof c === 'string' ? document.createTextNode(c) : c); });
    return e;
  }
  function clear(el) { while (el.firstChild) el.removeChild(el.firstChild); }
  function activeTab() { for (var i = 0; i < S.tabs.length; i++) if (S.tabs[i].id === S.active) return S.tabs[i]; return null; }

  // ---------------------------------------------------------------- overlay (native page hidden while true)
  function syncOverlay() {
    var open = !!view || !!menuOpen;
    if (open !== overlaySent) { overlaySent = open; post({ cmd: 'overlay', open: open }); }
  }
  function closeMenus() {
    menuOpen = null; sug.items = []; sug.sel = -1;
    var d = $('#dropdown'); d.classList.add('hidden'); clear(d);
    syncOverlay();
  }
  function closeAll() { closeMenus(); if (view) closeView(); }

  // ---------------------------------------------------------------- layout reporting
  function reportLayout() {
    var r = $('#content').getBoundingClientRect();
    post({ cmd: 'layout', x: r.left, y: r.top, w: r.width, h: r.height });
  }
  var lastRect = '';
  function layoutLoop() {
    var r = $('#content').getBoundingClientRect();
    var key = [r.left, r.top, r.width, r.height].map(Math.round).join(',');
    if (key !== lastRect) { lastRect = key; reportLayout(); }
  }
  if (window.ResizeObserver) new ResizeObserver(layoutLoop).observe($('#content'));
  window.addEventListener('resize', layoutLoop);

  // ---------------------------------------------------------------- toast
  var toastTimer = 0;
  function toast(t) {
    var el = $('#toast'); el.textContent = t; el.classList.add('show');
    clearTimeout(toastTimer); toastTimer = setTimeout(function () { el.classList.remove('show'); }, 3200);
  }

  // ---------------------------------------------------------------- tabs
  var dragId = 0;
  function letter(t) {
    var s = (t.title || t.url || '?').replace(/^https?:\/\//, '').trim();
    return (s[0] || '?').toUpperCase();
  }
  function favNode(t) {
    var f = h('span', { class: 'fav' });
    if (t.favicon) {
      var img = h('img', { src: t.favicon, alt: '', referrerpolicy: 'no-referrer', draggable: 'false' });
      img.addEventListener('error', function () { img.remove(); f.textContent = letter(t); });
      f.appendChild(img);
    } else f.textContent = letter(t);
    return f;
  }
  function renderTabs() {
    var box = $('#tabs'); clear(box);
    S.tabs.forEach(function (t, i) {
      var cls = 'tab' + (t.id === S.active ? ' active' : '') + (t.pinned ? ' pinned' : '') + (t.hibernated ? ' hib' : '') +
        (t.loading ? ' loading' : '') + (t.audible ? ' audible' : '') + (t.muted ? ' muted' : '');
      var el = h('div', { class: cls, role: 'tab', draggable: 'true', title: t.title || t.url, 'data-id': t.id }, [
        favNode(t),
        h('span', { class: 'ttl', text: t.title || 'New tab' }),
        h('button', { class: 'tbtn mute', title: t.muted ? 'Unmute tab' : 'Mute tab', text: t.muted ? '\uD83D\uDD07' : '\uD83D\uDD0A',
          onclick: function (e) { e.stopPropagation(); post({ cmd: 'mute_tab', tab: t.id, muted: !t.muted }); } }),
        h('button', { class: 'tbtn close', title: 'Close tab', text: '\u2715',
          onclick: function (e) { e.stopPropagation(); post({ cmd: 'close_tab', tab: t.id }); } })
      ]);
      el.addEventListener('click', function () { post({ cmd: 'activate_tab', tab: t.id }); if (view) closeView(); });
      el.addEventListener('auxclick', function (e) { if (e.button === 1) { e.preventDefault(); post({ cmd: 'close_tab', tab: t.id }); } });
      el.addEventListener('contextmenu', function (e) { e.preventDefault(); tabMenu(t, e.clientX, e.clientY); });
      el.addEventListener('dragstart', function (e) { dragId = t.id; try { e.dataTransfer.setData('text/plain', String(t.id)); e.dataTransfer.effectAllowed = 'move'; } catch (x) { /* ignore */ } });
      el.addEventListener('dragend', function () { dragId = 0; markDrop(null, ''); });
      el.addEventListener('dragover', function (e) {
        if (!dragId || dragId === t.id) return;
        e.preventDefault();
        var r = el.getBoundingClientRect();
        var vertical = $('#app').classList.contains('vertical');
        var before = vertical ? (e.clientY - r.top) < r.height / 2 : (e.clientX - r.left) < r.width / 2;
        markDrop(el, before ? 'drop-before' : 'drop-after');
      });
      el.addEventListener('drop', function (e) {
        e.preventDefault();
        if (!dragId || dragId === t.id) return;
        var r = el.getBoundingClientRect();
        var vertical = $('#app').classList.contains('vertical');
        var before = vertical ? (e.clientY - r.top) < r.height / 2 : (e.clientX - r.left) < r.width / 2;
        var from = S.tabs.findIndex(function (x) { return x.id === dragId; });
        var to = i + (before ? 0 : 1);
        if (from >= 0 && from < to) to -= 1;
        post({ cmd: 'move_tab', tab: dragId, to: Math.max(0, to) });
        dragId = 0; markDrop(null, '');
      });
      box.appendChild(el);
    });
  }
  function markDrop(el, cls) {
    var all = document.querySelectorAll('.tab.drop-before,.tab.drop-after');
    for (var i = 0; i < all.length; i++) all[i].classList.remove('drop-before', 'drop-after');
    if (el && cls) el.classList.add(cls);
  }

  // ---------------------------------------------------------------- toolbar state
  function renderToolbar() {
    var t = activeTab();
    $('#back').disabled = !(t && t.can_back);
    $('#fwd').disabled = !(t && t.can_forward);
    $('#reload').textContent = t && t.loading ? '\u2715' : '\u21BB';
    $('#reload').title = t && t.loading ? 'Stop' : 'Reload (Ctrl+R)';
    var u = $('#url');
    if (document.activeElement !== u) u.value = t ? t.url : '';
    var star = $('#star');
    star.textContent = t && t.bookmarked ? '\u2605' : '\u2606';
    star.style.color = t && t.bookmarked ? 'var(--accent)' : '';
    star.disabled = !t || t.internal || !/^https?:/i.test(t.url || '');
    var sh = $('#shield');
    var internal = !t || t.internal || !/^https?:/i.test(t.url || '');
    sh.classList.toggle('hidden', internal);
    if (!internal) {
      var off = t.site_off || !S.settings.adblock;
      sh.classList.toggle('off', !!off); sh.classList.toggle('on', !off);
      $('#shield-n').textContent = off ? 'off' : String(t.blocked || 0);
    }
    var actList = downloads.filter(function (d) { return d.state === 'active'; });
    var act = actList.length;
    var b = $('#dl-n'); b.textContent = String(act); b.classList.toggle('hidden', act === 0);
    var dlb = $('#dl'); dlb.classList.toggle('busy', act > 0);
    var rec = 0, tot = 0, known = true;
    actList.forEach(function (d) { rec += d.received; if (d.total > 0) tot += d.total; else known = false; });
    var ring = $('#dl-bar');
    ring.classList.toggle('indet', act > 0 && (!known || tot === 0));
    ring.firstChild.style.width = (act > 0 && known && tot > 0 ? Math.min(100, Math.round(rec * 100 / tot)) : 0) + '%';
    dlb.title = act ? 'Downloading ' + act + ' file' + (act > 1 ? 's' : '') + (known && tot > 0 ? ' - ' + Math.round(rec * 100 / tot) + '%' : '') : 'Downloads (Ctrl+J)';
  }
  function applySettings() {
    var s = S.settings || {};
    var root = document.documentElement;
    root.dataset.theme = s.theme || 'system';
    if (s.accent) {
      root.style.setProperty('--accent', s.accent);
      var m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(s.accent);
      if (m) {
        var lum = (0.299 * parseInt(m[1], 16) + 0.587 * parseInt(m[2], 16) + 0.114 * parseInt(m[3], 16)) / 255;
        root.style.setProperty('--on-accent', lum > 0.6 ? '#0c0d13' : '#ffffff');
      }
    }
    var app = $('#app');
    app.classList.toggle('vertical', s.layout !== 'horizontal');
    app.classList.toggle('horizontal', s.layout === 'horizontal');
  }

  // ---------------------------------------------------------------- permissions bar
  var KIND = { camera: 'use your camera', microphone: 'use your microphone', location: 'know your location', notifications: 'show notifications' };
  function renderPerm() {
    var bar = $('#permbar'); clear(bar);
    if (!permQueue.length) { bar.classList.add('hidden'); return; }
    var p = permQueue[0];
    var remember = h('input', { type: 'checkbox', checked: true });
    bar.classList.remove('hidden');
    bar.appendChild(h('span', { class: 'grow', text: p.host + ' wants to ' + (KIND[p.kind] || p.kind) + '.' }));
    bar.appendChild(h('label', { class: 'check' }, [remember, ' Remember for this site']));
    bar.appendChild(h('button', { class: 'btn primary', text: 'Allow', onclick: function () { answerPerm(p, true, remember.checked); } }));
    bar.appendChild(h('button', { class: 'btn', text: 'Block', onclick: function () { answerPerm(p, false, remember.checked); } }));
  }
  function answerPerm(p, allow, remember) {
    post({ cmd: 'permission_answer', token: p.token, allow: allow, remember: remember });
    permQueue.shift(); renderPerm();
  }

  // ---------------------------------------------------------------- menus
  function showPop(items, x, y, width) {
    var d = $('#dropdown'); clear(d);
    items.forEach(function (it) {
      if (it === '-') { d.appendChild(h('div', { class: 'sep' })); return; }
      if (it.header) { d.appendChild(h('div', { class: 'hd', text: it.header })); return; }
      var row = h('div', { class: 'mi' + (it.disabled ? ' dis' : '') }, [h('span', { text: it.label }), it.key ? h('span', { class: 'k', text: it.key }) : null]);
      row.addEventListener('click', function () { closeMenus(); if (!it.disabled) it.run(); });
      d.appendChild(row);
    });
    d.style.left = Math.max(0, x) + 'px'; d.style.top = Math.max(0, y) + 'px';
    d.style.width = width ? width + 'px' : '';
    d.classList.remove('hidden');
  }
  // Tab search: type to filter open tabs, Enter or click to switch.
  function tabSearch() {
    if (menuOpen === 'tabs') { closeMenus(); return; }
    closeMenus(); if (view) closeView();
    menuOpen = 'tabs';
    var d = $('#dropdown'); clear(d);
    var o = contentOrigin();
    var box = h('input', { type: 'text', class: 'searchbox', placeholder: 'Search open tabs', spellcheck: 'false' });
    var list = h('div', {});
    var sel = 0, shown = [];
    function render() {
      clear(list);
      var q = box.value.trim().toLowerCase();
      shown = S.tabs.filter(function (t) { return !q || ((t.title || '') + ' ' + (t.url || '')).toLowerCase().indexOf(q) >= 0; }).slice(0, 12);
      if (sel >= shown.length) sel = Math.max(0, shown.length - 1);
      if (!shown.length) list.appendChild(h('div', { class: 'hd', text: 'No matching tabs' }));
      shown.forEach(function (t, i) {
        var row = h('div', { class: 'sug' + (i === sel ? ' sel' : '') }, [
          h('span', { class: 'st', text: t.title || t.url || 'New tab' }),
          h('span', { class: 'su', text: t.site || '' })
        ]);
        row.addEventListener('click', function () { closeMenus(); post({ cmd: 'activate_tab', tab: t.id }); });
        list.appendChild(row);
      });
    }
    box.addEventListener('input', function () { sel = 0; render(); });
    box.addEventListener('keydown', function (e) {
      if (e.key === 'ArrowDown') { e.preventDefault(); sel = Math.min(shown.length - 1, sel + 1); render(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); sel = Math.max(0, sel - 1); render(); }
      else if (e.key === 'Enter' && shown[sel]) { e.preventDefault(); var id = shown[sel].id; closeMenus(); post({ cmd: 'activate_tab', tab: id }); }
    });
    d.appendChild(h('div', { class: 'pad' }, [box]));
    d.appendChild(list);
    d.style.left = Math.max(0, o.x + o.w / 2 - 230) + 'px'; d.style.top = '8px'; d.style.width = '460px';
    d.classList.remove('hidden');
    render(); box.focus();
    syncOverlay();
  }
  function contentOrigin() { var r = $('#content').getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width }; }
  function mainMenu() {
    if (menuOpen === 'menu') { closeMenus(); return; }
    closeMenus(); menuOpen = 'menu';
    var o = contentOrigin(), t = activeTab();
    showPop([
      { label: 'New tab', key: 'Ctrl+T', run: function () { post({ cmd: 'new_tab' }); } },
      { label: 'Reopen closed tab', key: 'Ctrl+Shift+T', run: function () { post({ cmd: 'reopen_closed' }); } },
      '-',
      { label: 'Search tabs', key: 'Ctrl+Shift+A', run: function () { tabSearch(); } },
      { label: 'History', key: 'Ctrl+H', run: function () { openView('history'); } },
      { label: 'Bookmarks', run: function () { openView('bookmarks'); } },
      { label: 'Downloads', key: 'Ctrl+J', run: function () { downloadsPop(); } },
      { label: 'Task manager', run: function () { openView('meter'); } },
      '-',
      { label: 'Find in page', key: 'Ctrl+F', run: function () { openFind(); } },
      { label: 'Zoom in', key: 'Ctrl++', run: function () { if (t) post({ cmd: 'zoom', tab: t.id, action: 'in' }); } },
      { label: 'Zoom out', key: 'Ctrl+-', run: function () { if (t) post({ cmd: 'zoom', tab: t.id, action: 'out' }); } },
      { label: 'Reset zoom', key: 'Ctrl+0', run: function () { if (t) post({ cmd: 'zoom', tab: t.id, action: 'reset' }); } },
      { label: 'Picture in picture', run: function () { if (t) post({ cmd: 'pip', tab: t.id }); } },
      { label: 'Print...', run: function () { if (t) post({ cmd: 'print', tab: t.id }); } },
      { label: 'Developer tools', key: 'F12', run: function () { if (t) post({ cmd: 'devtools', tab: t.id }); } },
      '-',
      { label: 'Full screen', key: 'F11', run: function () { post({ cmd: 'fullscreen' }); } },
      { label: S.settings.layout === 'vertical' ? 'Use horizontal tabs' : 'Use vertical tabs', run: function () { post({ cmd: 'set_setting', key: 'layout', value: S.settings.layout === 'vertical' ? 'horizontal' : 'vertical' }); } },
      { label: 'DRM / Widevine test', run: function () { if (t) { if (view) closeView(); post({ cmd: 'navigate', tab: t.id, input: 'about:drm' }); } } },
      { label: 'Report a problem...', run: function () { reportPop(); } },
      { label: 'Settings', key: 'Ctrl+,', run: function () { openView('settings'); } }
    ], o.w - 250, 0, 240);
    syncOverlay();
  }
  function tabMenu(t, cx, cy) {
    closeMenus(); menuOpen = 'ctx';
    var o = contentOrigin();
    showPop([
      { label: t.pinned ? 'Unpin tab' : 'Pin tab', run: function () { post({ cmd: 'pin_tab', tab: t.id, pinned: !t.pinned }); } },
      { label: t.muted ? 'Unmute tab' : 'Mute tab', run: function () { post({ cmd: 'mute_tab', tab: t.id, muted: !t.muted }); } },
      { label: 'Duplicate', run: function () { post({ cmd: 'duplicate_tab', tab: t.id }); } },
      { label: 'Reload', run: function () { post({ cmd: 'reload', tab: t.id }); } },
      '-',
      { label: 'Close tab', run: function () { post({ cmd: 'close_tab', tab: t.id }); } },
      { label: 'Close other tabs', run: function () { post({ cmd: 'close_others', tab: t.id }); } },
      { label: 'Reopen closed tab', run: function () { post({ cmd: 'reopen_closed' }); } }
    ], Math.min(cx, o.x + o.w - 230) - o.x, Math.max(0, cy - o.y), 220);
    syncOverlay();
  }
  // Report a problem: shows the sanitised text for review; nothing leaves the browser until the user clicks.
  function reportPop() {
    closeMenus(); menuOpen = 'report';
    var d = $('#dropdown'); clear(d);
    var ta = h('textarea', { class: 'rptxt', rows: '14', spellcheck: 'false' });
    ta.value = 'Collecting diagnostics...';
    var title = h('input', { class: 'rptitle', type: 'text', placeholder: 'Short summary of the problem', maxlength: '120' });
    d.appendChild(h('div', { class: 'shieldpop rpt' }, [
      h('div', { class: 'hd', text: 'Report a problem' }),
      h('div', { class: 'note', text: 'Review and edit everything below. Nothing is sent automatically: the button opens a GitHub issue draft in a new tab that you submit yourself. No history, bookmarks, cookies or page contents are included.' }),
      title, ta,
      h('div', { class: 'row' }, [
        h('button', { class: 'btn', text: 'Copy', onclick: function () {
          try { navigator.clipboard.writeText(title.value + '\n\n' + ta.value); toast('Copied'); } catch (e) { ta.select(); toast('Press Ctrl+C to copy'); }
        } }),
        h('button', { class: 'btn primary', text: 'Open GitHub issue', onclick: function () {
          post({ cmd: 'report_open', title: title.value, body: ta.value }); closeMenus();
        } })
      ])
    ]));
    var o = contentOrigin();
    d.style.left = Math.max(0, o.w - 460) + 'px'; d.style.top = '0px'; d.style.width = '440px';
    d.classList.remove('hidden');
    reportTa = ta;
    post({ cmd: 'report_draft' });
    syncOverlay();
  }
  var reportTa = null;

  // Site panel: everything that is per-site in one popup (filtering, fingerprint protection, zoom, permissions).
  var siteInfo = null;
  function shieldPop() {
    var t = activeTab(); if (!t) return;
    if (menuOpen === 'shield') { closeMenus(); return; }
    closeMenus(); menuOpen = 'shield';
    siteInfo = null;
    post({ cmd: 'site_info', host: t.host || t.site });
    paintSitePop();
    var o = contentOrigin(), r = $('#shield').getBoundingClientRect();
    var d = $('#dropdown');
    d.style.left = Math.max(0, Math.min(r.left - o.x - 150, o.w - 330)) + 'px'; d.style.top = '0px'; d.style.width = '320px';
    d.classList.remove('hidden');
    syncOverlay();
  }
  function paintSitePop() {
    if (menuOpen !== 'shield') return;
    var t = activeTab(); if (!t) return;
    var d = $('#dropdown'); clear(d);
    var info = siteInfo, host = t.host || t.site;
    function sw(checked, onchange) {
      var c = h('input', { type: 'checkbox', checked: checked });
      c.addEventListener('change', function () { onchange(c.checked); });
      return h('label', { class: 'sw' }, [c, h('i')]);
    }
    var kids = [
      h('div', { class: 'hd', text: t.site }),
      h('div', { class: 'big', text: String(t.blocked || 0) }),
      h('div', { class: 'sub', text: 'requests blocked on this page' }),
      h('div', { class: 'row' }, [h('div', { class: 'lbl', text: 'Block ads and trackers here' }),
        sw(!t.site_off, function (on) { post({ cmd: 'site_toggle', host: t.site, enabled: on }); closeMenus(); })]),
      h('div', { class: 'row' }, [h('div', { class: 'lbl', text: 'Fingerprint protection here' }),
        sw(!(info && info.fp_off), function (on) { post({ cmd: 'site_fp', host: t.site, enabled: on }); closeMenus(); })]),
      h('div', { class: 'row' }, [h('div', { class: 'lbl', text: 'Zoom ' + Math.round((t.zoom || 1) * 100) + '%' }),
        h('div', { class: 'zbtns' }, [
          h('button', { class: 'zb', text: '\u2212', title: 'Zoom out', onclick: function () { post({ cmd: 'zoom', tab: t.id, action: 'out' }); } }),
          h('button', { class: 'zb', text: 'Reset', title: 'Reset zoom', onclick: function () { post({ cmd: 'zoom', tab: t.id, action: 'reset' }); } }),
          h('button', { class: 'zb', text: '+', title: 'Zoom in', onclick: function () { post({ cmd: 'zoom', tab: t.id, action: 'in' }); } })
        ])])
    ];
    if (info) {
      var names = { camera: 'Camera', microphone: 'Microphone', location: 'Location', notifications: 'Notifications' };
      Object.keys(names).forEach(function (k) {
        var v = info.perms[k];
        var sel = h('select', { class: 'psel' }, [
          h('option', { value: 'ask', text: 'Ask' }), h('option', { value: 'allow', text: 'Allow' }), h('option', { value: 'block', text: 'Block' })
        ]);
        sel.value = v === true ? 'allow' : v === false ? 'block' : 'ask';
        sel.addEventListener('change', function () {
          post({ cmd: 'site_perm_set', host: host, kind: k, allow: sel.value === 'allow' ? true : sel.value === 'block' ? false : null });
        });
        kids.push(h('div', { class: 'row' }, [h('div', { class: 'lbl', text: names[k] }), sel]));
      });
    }
    if (!S.settings.adblock) kids.push(h('div', { class: 'note', text: 'Blocking is turned off globally in Settings.' }));
    if (!S.settings.fingerprint_resistance) kids.push(h('div', { class: 'note', text: 'Fingerprint protection is turned off globally in Settings.' }));
    kids.push(h('div', { class: 'note', text: 'Changing filtering or fingerprint protection reloads the page.' }));
    d.appendChild(h('div', { class: 'shieldpop' }, kids));
    syncOverlay();
  }

  // ---------------------------------------------------------------- omnibox + suggestions
  var urlEl = $('#url');
  function renderSug() {
    var d = $('#dropdown');
    if (!sug.items.length) { if (menuOpen === 'sug') closeMenus(); return; }
    menuOpen = 'sug'; clear(d);
    var o = contentOrigin(), r = $('#omni').getBoundingClientRect();
    sug.items.forEach(function (it, i) {
      var row = h('div', { class: 'sug' + (i === sug.sel ? ' sel' : '') }, [
        h('span', { class: 'ic', text: it.kind === 'bookmark' ? '\u2605' : it.kind === 'search' ? '\uD83D\uDD0D' : '\u29D6' }),
        h('span', { class: 'st', text: it.title || it.url }),
        it.kind !== 'search' && it.title ? h('span', { class: 'su', text: it.url }) : null
      ]);
      row.addEventListener('mousedown', function (e) { e.preventDefault(); go(it.kind === 'search' ? it.url : it.url); });
      d.appendChild(row);
    });
    d.style.left = Math.max(0, r.left - o.x) + 'px'; d.style.top = '0px'; d.style.width = r.width + 'px';
    d.classList.remove('hidden');
    syncOverlay();
  }
  function go(text) {
    var t = activeTab(); if (!t || !String(text).trim()) return;
    // An open panel (Settings, History, ...) hides the page, so leave it or the new site loads unseen.
    if (view) closeView();
    closeMenus();
    post({ cmd: 'navigate', tab: t.id, input: text });
    urlEl.blur();
  }
  // Inline autocomplete: if the typed text is the start of a site you have visited, fill in the rest (selected,
  // so typing on or Backspace removes it; Enter opens the completed address).
  var lastDelete = false;
  function inlineComplete(items) {
    var q = sug.raw;
    if (lastDelete || !q || /\s/.test(q) || urlEl.selectionStart !== q.length || urlEl.value !== q) return;
    var lq = q.toLowerCase();
    for (var i = 0; i < items.length; i++) {
      var it = items[i]; if (it.kind === 'search') continue;
      var disp = it.url.replace(/^https?:\/\//i, '').replace(/^www\./i, '');
      if (disp.length > q.length && disp.toLowerCase().indexOf(lq) === 0) {
        var host = disp.split('/')[0];
        var comp = host.length > q.length && host.toLowerCase().indexOf(lq) === 0 ? host : disp;
        urlEl.value = q + comp.slice(q.length);
        urlEl.setSelectionRange(q.length, urlEl.value.length);
        return;
      }
    }
  }
  urlEl.addEventListener('focus', function () { urlEl.select(); });
  urlEl.addEventListener('input', function (e) {
    lastDelete = !!(e && e.inputType && e.inputType.indexOf('delete') === 0);
    var q = urlEl.value.trim();
    sug.raw = q;
    if (!q) { sug.items = []; closeMenus(); return; }
    sug.id += 1;
    post({ cmd: 'suggest', id: sug.id, q: q });
    // immediate first row so Enter always has an obvious target
    sug.items = [{ kind: 'search', title: q, url: q }]; sug.sel = -1; renderSug();
  });
  urlEl.addEventListener('keydown', function (e) {
    if (e.key === 'Enter') { e.preventDefault(); go(sug.sel >= 0 && sug.items[sug.sel] ? sug.items[sug.sel].url : urlEl.value); }
    else if (e.key === 'ArrowDown' && sug.items.length) { e.preventDefault(); sug.sel = (sug.sel + 1) % sug.items.length; renderSug(); }
    else if (e.key === 'ArrowUp' && sug.items.length) { e.preventDefault(); sug.sel = (sug.sel - 1 + sug.items.length) % sug.items.length; renderSug(); }
    else if (e.key === 'Escape') { closeMenus(); renderToolbar(); urlEl.blur(); }
  });
  urlEl.addEventListener('blur', function () { setTimeout(function () { if (menuOpen === 'sug') closeMenus(); renderToolbar(); }, 120); });

  // ---------------------------------------------------------------- find bar
  function openFind() {
    findOpen = true; $('#findbar').classList.remove('hidden'); $('#find-q').focus(); $('#find-q').select();
  }
  function closeFind() {
    if (!findOpen) return; findOpen = false; $('#findbar').classList.add('hidden'); $('#find-res').textContent = '';
    var t = activeTab(); if (t) post({ cmd: 'find_close', tab: t.id });
  }
  function doFind(forward) {
    var t = activeTab(), q = $('#find-q').value; if (!t) return;
    post({ cmd: 'find', tab: t.id, query: q, forward: forward, case: $('#find-case').checked });
    if (!q) $('#find-res').textContent = '';
  }
  $('#find-q').addEventListener('input', function () { doFind(true); });
  $('#find-q').addEventListener('keydown', function (e) {
    if (e.key === 'Enter') { e.preventDefault(); doFind(!e.shiftKey); }
    else if (e.key === 'Escape') { closeFind(); }
  });
  $('#find-next').addEventListener('click', function () { doFind(true); });
  $('#find-prev').addEventListener('click', function () { doFind(false); });
  $('#find-close').addEventListener('click', closeFind);
  $('#find-case').addEventListener('change', function () { doFind(true); });

  // ---------------------------------------------------------------- views
  function openView(name) {
    closeMenus(); closeFind_noPost();
    view = name; renderView(); syncOverlay();
  }
  function closeFind_noPost() { /* find stays usable only on pages; hide it while a panel is open */ }
  function closeView() {
    view = null; clearInterval(viewTimer); viewTimer = 0;
    var v = $('#view'); v.classList.add('hidden'); clear(v); syncOverlay();
  }
  function renderView() {
    clearInterval(viewTimer); viewTimer = 0;
    var v = $('#view'); v.classList.remove('hidden'); clear(v);
    if (view === 'settings') { renderSettings(v); post({ cmd: 'list_site_perms' }); }
    else if (view === 'history') { renderHistory(v); post({ cmd: 'list_history', q: '' }); }
    else if (view === 'bookmarks') { renderBookmarks(v); post({ cmd: 'list_bookmarks', q: '' }); }
    else if (view === 'downloads') { renderDownloads(v); post({ cmd: 'list_downloads' }); }
    else if (view === 'meter') { renderMeter(v); post({ cmd: 'meter' }); viewTimer = setInterval(function () { post({ cmd: 'meter' }); }, 2000); }
  }
  function openTarget(url) { var t = activeTab(); if (!t) return; closeView(); post({ cmd: 'navigate', tab: t.id, input: url }); }
  function ago(sec) {
    var d = Math.max(0, Math.floor(Date.now() / 1000) - sec);
    if (d < 90) return 'just now'; if (d < 5400) return Math.round(d / 60) + ' min ago';
    if (d < 129600) return Math.round(d / 3600) + ' h ago'; return Math.round(d / 86400) + ' d ago';
  }
  function head(title, extra) { return h('div', { class: 'row', style: 'border:0' }, [h('h1', { class: 'lbl', text: title, style: 'margin:0' }), extra]); }

  // ---- history
  function renderHistory(v) {
    var box = h('div', { class: 'wrap' });
    var q = h('input', { class: 'searchbox', type: 'text', placeholder: 'Search history', spellcheck: 'false' });
    q.addEventListener('input', function () { post({ cmd: 'list_history', q: q.value }); });
    box.appendChild(head('History', h('button', { class: 'btn danger', text: 'Clear all', onclick: function () { post({ cmd: 'history_clear' }); histItems = []; paintHistory(); } })));
    box.appendChild(q); box.appendChild(h('div', { class: 'list', id: 'hist-list' }));
    v.appendChild(box); setTimeout(function () { q.focus(); }, 0);
  }
  var histItems = [];
  function paintHistory() {
    var l = $('#hist-list'); if (!l) return; clear(l);
    if (!histItems.length) { l.appendChild(h('div', { class: 'empty', text: 'Nothing here yet.' })); return; }
    histItems.forEach(function (it) {
      var row = h('div', { class: 'item' }, [
        h('div', { class: 'col' }, [h('span', { class: 't', text: it.title || it.url }), h('span', { class: 'u', text: it.url })]),
        h('span', { class: 'when', text: ago(it.last_visit) }),
        h('button', { class: 'btn', text: 'Remove', onclick: function (e) { e.stopPropagation(); post({ cmd: 'history_delete', id: it.id }); histItems = histItems.filter(function (x) { return x.id !== it.id; }); paintHistory(); } })
      ]);
      row.addEventListener('click', function () { openTarget(it.url); });
      l.appendChild(row);
    });
  }

  // ---- bookmarks
  var bmItems = [];
  function renderBookmarks(v) {
    var box = h('div', { class: 'wrap' });
    var q = h('input', { class: 'searchbox', type: 'text', placeholder: 'Search bookmarks', spellcheck: 'false' });
    q.addEventListener('input', function () { post({ cmd: 'list_bookmarks', q: q.value }); });
    box.appendChild(head('Bookmarks')); box.appendChild(q); box.appendChild(h('div', { class: 'list', id: 'bm-list' }));
    v.appendChild(box); setTimeout(function () { q.focus(); }, 0);
  }
  function paintBookmarks() {
    var l = $('#bm-list'); if (!l) return; clear(l);
    if (!bmItems.length) { l.appendChild(h('div', { class: 'empty', text: 'No bookmarks yet. Press Ctrl+D on a page.' })); return; }
    bmItems.forEach(function (it) {
      var row = h('div', { class: 'item' }, [
        h('div', { class: 'col' }, [h('span', { class: 't', text: it.title || it.url }), h('span', { class: 'u', text: it.url })]),
        h('button', { class: 'btn', text: 'Remove', onclick: function (e) { e.stopPropagation(); post({ cmd: 'bookmark_remove', id: it.id }); bmItems = bmItems.filter(function (x) { return x.id !== it.id; }); paintBookmarks(); } })
      ]);
      row.addEventListener('click', function () { openTarget(it.url); });
      l.appendChild(row);
    });
  }

  // ---- downloads
  function fmt(n) { if (n < 1024) return n + ' B'; if (n < 1048576) return (n / 1024).toFixed(0) + ' KB'; if (n < 1073741824) return (n / 1048576).toFixed(1) + ' MB'; return (n / 1073741824).toFixed(2) + ' GB'; }
  function fname(p) { var s = String(p || '').split(/[\\/]/); return s[s.length - 1] || p; }
  function renderDownloads(v) {
    var box = h('div', { class: 'wrap' });
    box.appendChild(head('Downloads', h('span', {}, [
      h('button', { class: 'btn', text: 'Open folder', onclick: function () { post({ cmd: 'download_folder' }); } }), ' ',
      h('button', { class: 'btn', text: 'Clear finished', onclick: function () { post({ cmd: 'download_clear' }); } })
    ])));
    box.appendChild(h('div', { class: 'list', id: 'dl-list' }));
    v.appendChild(box); paintDownloads();
  }
  function dlItem(d) {
    var pct = d.total > 0 ? Math.min(100, Math.round(d.received * 100 / d.total)) : (d.state === 'done' ? 100 : 0);
    var bar = h('div', { class: 'prog' + (d.state === 'done' ? ' done' : (d.state === 'failed' || d.state === 'cancelled') ? ' bad' : '') + (d.state === 'active' && d.total <= 0 ? ' indet' : '') }, [h('div')]);
    bar.firstChild.style.width = pct + '%';
    var status = d.state === 'done' ? fmt(d.total || d.received) : d.state === 'active' ? fmt(d.received) + (d.total > 0 ? ' of ' + fmt(d.total) : '') :
      d.state.charAt(0).toUpperCase() + d.state.slice(1) + (d.total > 0 ? ' - ' + fmt(d.received) + ' of ' + fmt(d.total) : '');
    var btns = [];
    if (d.state === 'active') btns.push(h('button', { class: 'btn', text: 'Pause', onclick: function () { post({ cmd: 'download_pause', id: d.id }); } }));
    if (d.state === 'paused') btns.push(h('button', { class: 'btn', text: 'Resume', onclick: function () { post({ cmd: 'download_resume', id: d.id }); } }));
    if (d.state === 'active' || d.state === 'paused') btns.push(h('button', { class: 'btn danger', text: 'Cancel', onclick: function () { post({ cmd: 'download_cancel', id: d.id }); } }));
    if (d.state === 'done') btns.push(h('button', { class: 'btn', text: 'Open', onclick: function () { post({ cmd: 'download_open', id: d.id }); } }));
    btns.push(h('button', { class: 'btn', text: 'Show in folder', onclick: function () { post({ cmd: 'download_folder', id: d.id }); } }));
    return h('div', { class: 'item nohover' }, [
      h('div', { class: 'col' }, [h('span', { class: 't', text: fname(d.path) }), h('span', { class: 'u', text: status }), bar]),
      h('span', {}, btns.map(function (b, i) { return i ? [' ', b] : [b]; }).reduce(function (a, b) { return a.concat(b); }, []))
    ]);
  }
  function paintDownloads() {
    var l = $('#dl-list'); if (!l || view !== 'downloads') return; clear(l);
    if (!downloads.length) { l.appendChild(h('div', { class: 'empty', text: 'No downloads.' })); return; }
    downloads.forEach(function (d) { l.appendChild(dlItem(d)); });
  }
  // Downloads popup: opens right under the toolbar button, over the page, like the shield popup.
  function downloadsPop() {
    if (menuOpen === 'dl') { closeMenus(); return; }
    closeMenus(); if (view) closeView(); menuOpen = 'dl';
    var d = $('#dropdown'); clear(d);
    d.appendChild(h('div', { class: 'dlpop' }, [
      h('div', { class: 'row nob' }, [h('div', { class: 'lbl hd', text: 'Downloads' }), h('span', {}, [
        h('button', { class: 'btn', text: 'Open folder', onclick: function () { post({ cmd: 'download_folder' }); } }), ' ',
        h('button', { class: 'btn', text: 'Clear finished', onclick: function () { post({ cmd: 'download_clear' }); } })])]),
      h('div', { class: 'list', id: 'dl-pop-list' }),
      h('div', { class: 'row nob' }, [h('button', { class: 'btn', text: 'Show all downloads', onclick: function () { openView('downloads'); } })])
    ]));
    var o = contentOrigin(), r = $('#dl').getBoundingClientRect();
    d.style.width = '460px'; d.style.left = Math.max(0, Math.min(r.right - o.x - 460, o.w - 460)) + 'px'; d.style.top = '0px';
    d.classList.remove('hidden');
    paintDlPop(); post({ cmd: 'list_downloads' });
    syncOverlay();
  }
  function paintDlPop() {
    var l = $('#dl-pop-list'); if (!l || menuOpen !== 'dl') return; clear(l);
    if (!downloads.length) { l.appendChild(h('div', { class: 'empty', text: 'No downloads.' })); return; }
    downloads.slice(0, 5).forEach(function (d) { l.appendChild(dlItem(d)); });
    if (downloads.length > 5) l.appendChild(h('div', { class: 'sub pad', text: (downloads.length - 5) + ' more in Show all downloads' }));
  }

  // ---- task manager (per-process + per-tab)
  function renderMeter(v) {
    var box = h('div', { class: 'wrap', id: 'meter-box' });
    box.appendChild(head('Task manager'));
    box.appendChild(h('div', { class: 'note', text: 'Kestrel plus every WebView2 process it started. Per-tab figures are the JS heap of each page; Windows does not attribute renderer processes to tabs.' }));
    box.appendChild(h('div', { id: 'meter-body' }));
    v.appendChild(box);
  }
  function paintMeter(m) {
    var b = $('#meter-body'); if (!b || view !== 'meter') return; clear(b);
    var total = 0, cpu = 0;
    (m.procs || []).forEach(function (p) { total += p.mem_mb; cpu += p.cpu; });
    b.appendChild(h('h2', { text: 'Total: ' + total.toFixed(0) + ' MB, CPU ' + cpu.toFixed(1) + '%' }));
    var t1 = h('table', { class: 't' }, [h('tr', {}, [h('th', { text: 'Process' }), h('th', { text: 'PID' }), h('th', { class: 'n', text: 'Memory' }), h('th', { class: 'n', text: 'CPU' })])]);
    (m.procs || []).slice().sort(function (a, b2) { return b2.mem_mb - a.mem_mb; }).forEach(function (p) {
      t1.appendChild(h('tr', {}, [h('td', { text: p.name }), h('td', { text: String(p.pid) }), h('td', { class: 'n', text: p.mem_mb.toFixed(1) + ' MB' }), h('td', { class: 'n', text: p.cpu.toFixed(1) + '%' })]));
    });
    b.appendChild(t1);
    b.appendChild(h('h2', { text: 'Tabs (JS heap)' }));
    var t2 = h('table', { class: 't' }, [h('tr', {}, [h('th', { text: 'Tab' }), h('th', { class: 'n', text: 'JS heap' }), h('th', { text: 'State' })])]);
    (m.tabs || []).forEach(function (t) {
      t2.appendChild(h('tr', {}, [h('td', { text: (t.title || '').slice(0, 70) }), h('td', { class: 'n', text: t.hibernated ? '-' : (t.heap / 1048576).toFixed(1) + ' MB' }), h('td', { text: t.hibernated ? 'asleep' : 'live' })]));
    });
    b.appendChild(t2);
  }

  // ---- settings
  function row(label, sub, control) {
    return h('div', { class: 'row' }, [h('div', { class: 'lbl' }, [h('div', { text: label }), sub ? h('div', { class: 'sub', text: sub }) : null]), control]);
  }
  function setKey(key, value) { post({ cmd: 'set_setting', key: key, value: value }); }
  function toggle(key, label, sub) {
    var i = h('input', { type: 'checkbox', checked: !!S.settings[key] });
    i.addEventListener('change', function () { setKey(key, i.checked); });
    return row(label, sub, h('label', { class: 'sw' }, [i, h('i')]));
  }
  function select(key, label, opts, sub) {
    var s = h('select', {}, opts.map(function (o) { var op = h('option', { value: o[0], text: o[1] }); if (S.settings[key] === o[0]) op.selected = true; return op; }));
    s.addEventListener('change', function () { setKey(key, s.value); });
    return row(label, sub, s);
  }
  function renderSettings(v) {
    var s = S.settings, box = h('div', { class: 'wrap' }), pages = {}, cur = null;
    function sect(cat, title) {
      cur = pages[cat] = pages[cat] || h('div', { class: 'spage' });
      if (title) cur.appendChild(h('h2', { text: title }));
    }
    box.appendChild(h('h1', { text: 'Settings' }));

    sect('general', 'Appearance');
    cur.appendChild(select('theme', 'Theme', [['system', 'Follow system'], ['dark', 'Dark'], ['light', 'Light']]));
    var col = h('input', { type: 'color', value: s.accent || '#8fb0ff' });
    col.addEventListener('change', function () { setKey('accent', col.value); });
    cur.appendChild(row('Accent color', '', col));
    cur.appendChild(select('layout', 'Tab layout', [['vertical', 'Vertical sidebar'], ['horizontal', 'Horizontal tabs']], 'Also available from the menu.'));

    sect('general', 'Search and startup');
    cur.appendChild(select('search_engine', 'Default search engine', [['duckduckgo', 'DuckDuckGo'], ['google', 'Google'], ['brave', 'Brave Search'], ['startpage', 'Startpage']]));
    cur.appendChild(toggle('restore_session', 'Restore tabs on startup', 'Only the active tab loads at once; the rest wait until you open them.'));
    var hib = h('input', { type: 'number', min: '0', max: '1440', value: String(s.hibernate_minutes != null ? s.hibernate_minutes : 15) });
    hib.addEventListener('change', function () { var n = Math.max(0, Math.min(1440, parseInt(hib.value, 10) || 0)); setKey('hibernate_minutes', n); });
    cur.appendChild(row('Hibernate inactive tabs after (minutes)', '0 = never. A hibernated tab frees its renderer and reloads when you click it.', hib));
    var dir = h('input', { type: 'text', value: s.download_dir || '', placeholder: 'Default: your Downloads folder' });
    dir.addEventListener('change', function () { setKey('download_dir', dir.value.trim()); });
    cur.appendChild(row('Download folder', 'Absolute path, e.g. D:\\Downloads', dir));

    sect('blocking', 'Ad blocking');
    cur.appendChild(toggle('adblock', 'Block ads and trackers', 'EasyList, EasyPrivacy, uBlock filters, Peter Lowe\u2019s list.'));
    cur.appendChild(toggle('cosmetic_filtering', 'Hide ad elements and run scriptlets'));
    cur.appendChild(toggle('youtube_adblock', 'YouTube ad skipping', 'Applies to pages loaded after the change.'));
    sect('privacy', 'Privacy and security');
    cur.appendChild(toggle('block_third_party_cookies', 'Block third-party cookies', 'Best effort (see README). The browser-level part needs a restart.'));
    cur.appendChild(toggle('strip_tracking', 'Remove tracking parameters from links', 'utm_*, fbclid, gclid and similar.'));
    cur.appendChild(toggle('https_only', 'HTTPS-only mode', 'Upgrades http:// and warns before falling back.'));
    cur.appendChild(toggle('send_gpc', 'Send Global Privacy Control and Do Not Track'));
    cur.appendChild(toggle('fingerprint_resistance', 'Reduce browser fingerprinting', 'Applies to pages loaded after the change. May break a few sites.'));
    cur.appendChild(toggle('search_suggestions', 'Search suggestions in the address bar', 'Sends what you type (not addresses) to your search engine to get suggestions. Off = only your bookmarks and history are used.'));
    cur.appendChild(toggle('clear_on_exit', 'Clear browsing data when Kestrel closes', 'Cookies, cache, site storage, history. Tabs are not restored.'));
    cur.appendChild(row('Browsing data', 'Cookies, cache, site storage and history, right now.', h('button', { class: 'btn danger', text: 'Clear now', onclick: function () { post({ cmd: 'clear_browsing_data' }); } })));
    cur.appendChild(h('div', { id: 'perm-list' }));

    sect('general', 'Import');
    cur.appendChild(row('Import bookmarks', 'Reads the default profile of Chrome or Edge. Passwords are not imported.', h('span', {}, [
      h('button', { class: 'btn', text: 'Chrome', onclick: function () { post({ cmd: 'import_bookmarks', browser: 'chrome' }); } }), ' ',
      h('button', { class: 'btn', text: 'Edge', onclick: function () { post({ cmd: 'import_bookmarks', browser: 'edge' }); } })])));

    sect('extensions', 'Extensions');
    cur.appendChild(row('Unpacked extensions', 'Put each unpacked extension (the folder containing manifest.json) in its own subfolder, then restart Kestrel. There is no toolbar for extension buttons or popups, so content-style extensions work best. Kestrel already blocks ads and skips sponsor segments itself.', h('button', { class: 'btn', text: 'Open folder', onclick: function () { post({ cmd: 'open_extensions_folder' }); } })));
    cur.appendChild(h('div', { id: 'ext-list' }));
    post({ cmd: 'list_extensions' });

    sect('updates', 'Updates');
    cur.appendChild(toggle('auto_update', 'Download updates automatically', 'Checks every 6 hours and downloads in the background. Installing always waits for you.'));
    var repo = h('input', { type: 'text', value: s.update_repo || '', placeholder: 'owner/repository' });
    repo.addEventListener('change', function () { setKey('update_repo', repo.value.trim()); });
    cur.appendChild(row('Update source', 'GitHub repository whose latest release is used (needs a Setup .exe and a Portable .exe asset).', repo));
    cur.appendChild(row('Status', 'Downloads are verified against the published SHA-256 before they can be installed.', h('span', {}, [
      h('span', { id: 'upd-status', class: 'sub', text: 'Kestrel ' + (info.version || '') + ' ' }),
      h('button', { class: 'btn', id: 'upd-check', text: 'Check now', onclick: function () { post({ cmd: 'check_update' }); } }), ' ',
      h('button', { class: 'btn hidden', id: 'upd-apply', text: 'Restart to update', onclick: function () { post({ cmd: 'apply_update' }); } })])));
    post({ cmd: 'update_status' });

    sect('blocking', 'Filter lists');
    cur.appendChild(row('Update filter lists', 'Updated automatically every 24 hours.', h('span', {}, [h('span', { id: 'filter-status', class: 'sub', text: filterStatus + ' ' }), h('button', { class: 'btn', text: 'Update now', onclick: function () { post({ cmd: 'update_filters' }); } })])));

    sect('blocking', 'SponsorBlock (YouTube)');
    cur.appendChild(toggle('sponsorblock', 'Enable SponsorBlock', 'Looks up segments by a 4-character hash prefix of the video ID, never the ID itself.'));
    var cats = [['sponsor', 'Sponsor'], ['selfpromo', 'Self-promotion'], ['interaction', 'Interaction reminder'], ['intro', 'Intro'], ['outro', 'Outro / credits'], ['preview', 'Preview / recap'], ['filler', 'Filler / tangent'], ['music_offtopic', 'Non-music section']];
    cats.forEach(function (c) {
      var sel = h('select', {}, [['skip', 'Skip automatically'], ['button', 'Show skip button'], ['ignore', 'Ignore']].map(function (o) { var op = h('option', { value: o[0], text: o[1] }); if (((s.sb_cats || {})[c[0]] || 'ignore') === o[0]) op.selected = true; return op; }));
      sel.addEventListener('change', function () { var next = Object.assign({}, s.sb_cats || {}); next[c[0]] = sel.value; setKey('sb_cats', next); });
      cur.appendChild(row(c[1], '', sel));
    });
    cur.appendChild(toggle('dearrow', 'DeArrow titles (experimental)', 'Replaces clickbait titles with community titles where available. Titles only.'));

    sect('general', 'Start page speed dials');
    var dials = (s.speed_dials || []).slice();
    dials.forEach(function (d, i) {
      cur.appendChild(row(d.title, d.url, h('button', { class: 'btn', text: 'Remove', onclick: function () { dials.splice(i, 1); setKey('speed_dials', dials); } })));
    });
    var nt = h('input', { type: 'text', placeholder: 'Title', style: 'min-width:120px;width:140px' });
    var nu = h('input', { type: 'text', placeholder: 'https://example.com/' });
    cur.appendChild(row('Add speed dial', '', h('span', {}, [nt, ' ', nu, ' ', h('button', { class: 'btn', text: 'Add', onclick: function () {
      var u = nu.value.trim(); if (!/^https?:\/\//i.test(u)) { toast('Address must start with http:// or https://'); return; }
      dials.push({ title: (nt.value.trim() || u).slice(0, 80), url: u }); setKey('speed_dials', dials);
    } })])));

    sect('general', 'About');
    cur.appendChild(row('Kestrel ' + info.version, 'WebView2 runtime ' + (info.webview2 || 'unknown'), h('button', { class: 'btn', text: 'Reset all settings', onclick: function () { post({ cmd: 'reset_settings' }); } })));
    var cats = [['general', 'General'], ['privacy', 'Privacy'], ['blocking', 'Blocking'], ['extensions', 'Extensions'], ['updates', 'Updates']];
    var nav = h('div', { class: 'snav', role: 'tablist' });
    function show(c) {
      settingsCat = c;
      cats.forEach(function (x) { pages[x[0]].classList.toggle('hidden', x[0] !== c); });
      Array.prototype.forEach.call(nav.children, function (b) { b.classList.toggle('on', b.getAttribute('data-c') === c); });
    }
    cats.forEach(function (x) {
      var btn = h('button', { class: 'snavb', text: x[1], role: 'tab' }); btn.setAttribute('data-c', x[0]);
      btn.addEventListener('click', function () { show(x[0]); });
      nav.appendChild(btn);
    });
    box.appendChild(nav);
    cats.forEach(function (x) { box.appendChild(pages[x[0]]); });
    show(pages[settingsCat] ? settingsCat : 'general');
    v.appendChild(box);
  }
  var settingsCat = 'general';
  function paintExtensions(items) {
    var el = $('#ext-list'); if (!el) return; clear(el);
    if (!items.length) { el.appendChild(h('div', { class: 'sub', text: 'No extensions installed.' })); return; }
    items.forEach(function (x) {
      el.appendChild(row(x.name, (x.version ? 'v' + x.version + ' \u00b7 ' : '') + x.dir, h('button', { class: 'btn danger', text: 'Remove', onclick: function () { post({ cmd: 'remove_extension', dir: x.dir }); } })));
    });
  }
  function paintPerms() {
    var el = $('#perm-list'); if (!el || view !== 'settings') return; clear(el);
    if (!perms.length) return;
    el.appendChild(h('h2', { text: 'Saved site permissions' }));
    var byHost = {};
    perms.forEach(function (p) { (byHost[p.host] = byHost[p.host] || []).push(p); });
    Object.keys(byHost).forEach(function (host) {
      var txt = byHost[host].map(function (p) { return p.kind + ': ' + (p.allow ? 'allowed' : 'blocked'); }).join(', ');
      el.appendChild(row(host, txt, h('button', { class: 'btn', text: 'Forget', onclick: function () { post({ cmd: 'site_perm_clear', host: host }); } })));
    });
  }

  // ---------------------------------------------------------------- messages from Rust
  var handlers = {
    init: function (m) { info.version = m.version; info.webview2 = m.webview2; },
    state: function (m) {
      S.tabs = m.tabs; S.active = m.active; S.settings = m.settings; S.fullscreen = m.fullscreen;
      applySettings(); renderTabs(); renderToolbar();
    },
    toast: function (m) { toast(m.text); },
    extensions: function (m) { paintExtensions(m.items || []); },
    update: function (m) {
      S.updateReady = !!m.ready;
      var st = $('#upd-status'), ap = $('#upd-apply'), ck = $('#upd-check');
      if (st) st.textContent = (m.text || ('Kestrel ' + (m.current || ''))) + ' ';
      if (ap) ap.classList.toggle('hidden', !m.ready);
      if (ck) ck.disabled = m.state === 'checking' || m.state === 'downloading';
    },
    suggest: function (m) {
      if (m.id !== sug.id || document.activeElement !== urlEl) return;
      var items = [{ kind: 'search', title: sug.raw, url: sug.raw }];
      (m.items || []).forEach(function (it) { items.push(it); });
      sug.items = items; sug.sel = -1; renderSug();
      inlineComplete(items);
    },
    suggest_web: function (m) {
      if (m.id !== sug.id || document.activeElement !== urlEl) return;
      var have = {}; sug.items.forEach(function (it) { have[(it.title || it.url).toLowerCase()] = 1; });
      var sel = sug.sel;
      (m.items || []).slice(0, 5).forEach(function (s) {
        if (!have[s.toLowerCase()]) sug.items.push({ kind: 'search', title: s, url: s });
      });
      sug.sel = sel; renderSug();
    },
    history: function (m) { histItems = m.items || []; paintHistory(); },
    bookmarks: function (m) { bmItems = m.items || []; paintBookmarks(); },
    downloads: function (m) {
      var prev = {}; downloads.forEach(function (d) { prev[d.id] = d.state; });
      var next = m.items || [];
      if (dlSeen) {
        next.forEach(function (d) {
          if (!(d.id in prev) && d.state === 'active') toast('Download started: ' + fname(d.path));
          else if (prev[d.id] === 'active' && d.state === 'done') toast('Download finished: ' + fname(d.path));
          else if (prev[d.id] && prev[d.id] !== d.state && (d.state === 'failed')) toast('Download failed: ' + fname(d.path));
        });
      }
      dlSeen = true; downloads = next; renderToolbar(); paintDownloads(); paintDlPop();
    },
    perms: function (m) { perms = m.items || []; paintPerms(); },
    permission: function (m) { permQueue.push(m); renderPerm(); },
    meter: paintMeter,
    zoom: function (m) { toast('Zoom ' + Math.round(m.zoom * 100) + '%'); if (menuOpen === 'shield') setTimeout(paintSitePop, 30); },
    report_draft: function (m) { if (menuOpen === 'report' && reportTa) reportTa.value = m.text; },
    site_info: function (m) { siteInfo = m; paintSitePop(); },
    find_result: function (m) {
      var el = $('#find-res');
      if (!$('#find-q').value) { el.textContent = ''; return; }
      if (!m.found && !m.total) { el.textContent = 'No matches'; return; }
      el.textContent = m.total ? ((m.cur || '?') + ' of ' + (m.total >= 10000 ? '10000+' : m.total)) : '';
    },
    filter_status: function (m) { filterStatus = m.text; var el = $('#filter-status'); if (el) el.textContent = m.text + ' '; },
    focus_url: function () { closeMenus(); if (view) closeView(); urlEl.focus(); urlEl.select(); },
    view: function (m) { openView(m.name); },
    hotkey: function (m) { uiHotkey(m.name); }
  };
  window.__k = Object.freeze({ recv: function (m) { try { var f = handlers[m && m.type]; if (f) f(m); } catch (e) { /* keep UI alive */ } } });

  // ---------------------------------------------------------------- hotkeys
  function uiHotkey(name) {
    switch (name) {
      case 'focus-url': closeMenus(); if (view) closeView(); urlEl.focus(); urlEl.select(); break;
      case 'find': if (view) closeView(); openFind(); break;
      case 'find-next': if (findOpen) doFind(true); else openFind(); break;
      case 'find-prev': if (findOpen) doFind(false); break;
      case 'history': openView('history'); break;
      case 'downloads': downloadsPop(); break;
      case 'settings': openView('settings'); break;
      case 'tab-search': tabSearch(); break;
      case 'escape': if (menuOpen || view) closeAll(); else if (findOpen) closeFind(); break;
    }
  }
  function hotkeyFor(e) {
    var k = e.key, K = k.length === 1 ? k.toUpperCase() : k;
    if (e.altKey && !e.ctrlKey) { if (k === 'ArrowLeft') return 'back'; if (k === 'ArrowRight') return 'forward'; if (K === 'D') return 'focus-url'; return null; }
    if (e.ctrlKey && !e.altKey) {
      if (!e.shiftKey) {
        switch (K) {
          case 'T': return 'new-tab'; case 'W': return 'close-tab'; case 'L': return 'focus-url'; case 'F': return 'find';
          case 'G': return 'find-next'; case 'D': return 'bookmark'; case 'R': return 'reload'; case 'H': return 'history';
          case 'J': return 'downloads'; case ',': return 'settings'; case '=': case '+': return 'zoom-in'; case '-': return 'zoom-out';
          case '0': return 'zoom-reset'; case 'Tab': case 'PageDown': return 'next-tab'; case 'PageUp': return 'prev-tab';
          case 'F4': return 'close-tab'; case 'F5': return 'reload';
          case '1': case '2': case '3': case '4': case '5': case '6': case '7': case '8': return 'tab-' + K;
          case '9': return 'tab-last';
        }
        return null;
      }
      switch (K) { case 'T': return 'reopen-tab'; case 'R': return 'hard-reload'; case 'I': return 'devtools'; case 'G': return 'find-prev'; case 'A': return 'tab-search'; case 'Tab': return 'prev-tab'; case '+': return 'zoom-in'; }
      return null;
    }
    if (!e.ctrlKey && !e.altKey && !e.shiftKey) {
      switch (k) { case 'F5': return 'reload'; case 'F3': return 'find-next'; case 'F6': return 'focus-url'; case 'F11': return 'fullscreen'; case 'F12': return 'devtools'; }
    }
    if (e.shiftKey && !e.ctrlKey && !e.altKey && k === 'F3') return 'find-prev';
    return null;
  }
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') { e.preventDefault(); post({ cmd: 'hotkey', name: 'escape' }); return; }
    var n = hotkeyFor(e);
    if (n) { e.preventDefault(); if (view && /^(back|forward|reload|hard-reload|next-tab|prev-tab|tab-(\d|last))$/.test(n)) closeView(); post({ cmd: 'hotkey', name: n }); }
  }, true);

  // ---------------------------------------------------------------- wiring
  $('#newtab').addEventListener('click', function () { post({ cmd: 'new_tab' }); });
  $('#back').addEventListener('click', function () { var t = activeTab(); if (t) { if (view) closeView(); post({ cmd: 'back', tab: t.id }); } });
  $('#fwd').addEventListener('click', function () { var t = activeTab(); if (t) { if (view) closeView(); post({ cmd: 'forward', tab: t.id }); } });
  $('#reload').addEventListener('click', function () { var t = activeTab(); if (t) { if (view) closeView(); post({ cmd: t.loading ? 'stop' : 'reload', tab: t.id }); } });
  $('#star').addEventListener('click', function () { post({ cmd: 'hotkey', name: 'bookmark' }); });
  $('#dl').addEventListener('click', function (e) { e.stopPropagation(); downloadsPop(); });
  $('#menu').addEventListener('click', function (e) { e.stopPropagation(); mainMenu(); });
  $('#shield').addEventListener('click', function (e) { e.stopPropagation(); shieldPop(); });
  document.addEventListener('mousedown', function (e) {
    if (menuOpen && menuOpen !== 'sug' && !e.target.closest('#dropdown') && !e.target.closest('#menu') && !e.target.closest('#shield') && !e.target.closest('#dl')) closeMenus();
  });
  $('#tabbar').addEventListener('dragover', function (e) { if (dragId) e.preventDefault(); });
  window.addEventListener('blur', function () { if (menuOpen && menuOpen !== 'sug') closeMenus(); });

  post({ cmd: 'ready' });
  setTimeout(layoutLoop, 0);
})();
