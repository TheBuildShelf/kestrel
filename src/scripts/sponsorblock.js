// Kestrel built-in SponsorBlock (+ optional DeArrow). Injected at document start on every page;
// does nothing outside youtube.com. No page -> Rust channel exists: segment data is fetched here
// (hash-prefix API) and ALSO pushed in by the browser via window.__kestrelSB.setSegments().
(function (CFG) {
  'use strict';
  try {
    if (window.top !== window) return;
    if (!/(^|\.)youtube\.com$/.test(location.hostname)) return;
    if (window.__kestrelSB) return;

    var API = 'https://sponsor.ajay.app';
    var COLORS = { sponsor: '#00d400', selfpromo: '#ffff00', interaction: '#cc00ff', intro: '#00ffff',
                   outro: '#0202ed', preview: '#008fd6', filler: '#7300ff', music_offtopic: '#ff9900' };
    var NAMES = { sponsor: 'sponsor', selfpromo: 'self-promotion', interaction: 'interaction reminder',
                  intro: 'intro', outro: 'outro', preview: 'preview/recap', filler: 'filler',
                  music_offtopic: 'non-music section' };
    var cfg = CFG || {};
    var st = { vid: null, segs: [], skipped: {}, lastSkipAt: 0, toastTimer: 0, pushed: false };

    function enabledCats() {
      var out = [];
      var c = cfg.cats || {};
      for (var k in COLORS) { if (c[k] && c[k] !== 'ignore') out.push(k); }
      return out;
    }
    function action(cat) { return (cfg.cats && cfg.cats[cat]) || 'ignore'; }

    function vidFromLocation() {
      var u = location, m;
      if (u.pathname === '/watch') { m = /[?&]v=([\w-]{11})/.exec(u.search); return m ? m[1] : null; }
      m = /^\/(?:shorts|live|embed)\/([\w-]{11})/.exec(u.pathname);
      return m ? m[1] : null;
    }
    function video() { return document.querySelector('video.html5-main-video') || document.querySelector('video'); }
    function player() { return document.getElementById('movie_player') || document.body; }

    function toast(text) {
      var p = player();
      if (!p) return;
      var t = document.getElementById('kestrel-sb-toast');
      if (!t) {
        t = document.createElement('div');
        t.id = 'kestrel-sb-toast';
        t.style.cssText = 'position:absolute;left:16px;bottom:72px;z-index:99999;padding:8px 12px;border-radius:8px;' +
          'background:rgba(20,22,30,.92);color:#fff;font:500 13px system-ui,sans-serif;pointer-events:none;' +
          'box-shadow:0 4px 18px rgba(0,0,0,.4);transition:opacity .2s';
        p.appendChild(t);
      }
      t.textContent = text;
      t.style.opacity = '1';
      clearTimeout(st.toastTimer);
      st.toastTimer = setTimeout(function () { t.style.opacity = '0'; }, 2600);
    }

    function skipTo(v, seg, manual) {
      v.currentTime = seg.segment[1] + 0.01;
      st.lastSkipAt = Date.now();
      st.skipped[seg.UUID || seg.segment.join('-')] = true;
      toast((manual ? 'Skipped ' : 'Skipped ') + NAMES[seg.category] + ' (' + Math.round(seg.segment[1] - seg.segment[0]) + 's)');
      hideButton();
    }

    function showButton(seg, v) {
      var b = document.getElementById('kestrel-sb-btn');
      var p = player();
      if (!p) return;
      if (!b) {
        b = document.createElement('button');
        b.id = 'kestrel-sb-btn';
        b.style.cssText = 'position:absolute;right:16px;bottom:72px;z-index:99999;padding:9px 14px;border-radius:8px;' +
          'border:0;cursor:pointer;background:#fff;color:#111;font:600 13px system-ui,sans-serif;' +
          'box-shadow:0 4px 18px rgba(0,0,0,.4)';
        p.appendChild(b);
      }
      b.textContent = 'Skip ' + NAMES[seg.category] + ' ⇥';
      b.style.display = 'block';
      b.onclick = function (e) { e.stopPropagation(); skipTo(v, seg, true); };
    }
    function hideButton() {
      var b = document.getElementById('kestrel-sb-btn');
      if (b) b.style.display = 'none';
    }

    function tick() {
      var v = video();
      if (!v || !st.segs.length) return;
      var t = v.currentTime, inButtonSeg = null;
      for (var i = 0; i < st.segs.length; i++) {
        var s = st.segs[i];
        if (t >= s.segment[0] && t < s.segment[1] - 0.05) {
          var a = action(s.category);
          var key = s.UUID || s.segment.join('-');
          if (a === 'skip' && !st.skipped[key] && Date.now() - st.lastSkipAt > 400) { skipTo(v, s, false); return; }
          if (a === 'button') inButtonSeg = s;
        } else {
          delete st.skipped[s.UUID || s.segment.join('-')];
        }
      }
      if (inButtonSeg) showButton(inButtonSeg, v); else hideButton();
    }

    function drawMarkers() {
      var old = document.getElementById('kestrel-sb-bar');
      if (old) old.remove();
      var v = video();
      var list = document.querySelector('.ytp-progress-list');
      if (!v || !list || !isFinite(v.duration) || v.duration <= 0 || !st.segs.length) return;
      var bar = document.createElement('div');
      bar.id = 'kestrel-sb-bar';
      bar.style.cssText = 'position:absolute;left:0;right:0;top:0;bottom:0;pointer-events:none;z-index:40';
      st.segs.forEach(function (s) {
        var d = document.createElement('div');
        var l = Math.max(0, s.segment[0] / v.duration * 100), w = Math.max(0.2, (s.segment[1] - s.segment[0]) / v.duration * 100);
        d.style.cssText = 'position:absolute;top:0;bottom:0;left:' + l + '%;width:' + w + '%;background:' + COLORS[s.category] + ';opacity:.85';
        d.title = NAMES[s.category];
        bar.appendChild(d);
      });
      list.appendChild(bar);
    }

    function accept(segs) {
      var allowed = enabledCats();
      st.segs = (segs || []).filter(function (s) {
        return s && s.segment && s.segment.length === 2 && allowed.indexOf(s.category) >= 0 &&
               (!s.actionType || s.actionType === 'skip' || s.actionType === 'mute') && isFinite(s.segment[0]) && isFinite(s.segment[1]);
      }).sort(function (a, b) { return a.segment[0] - b.segment[0]; });
      st.skipped = {};
      drawMarkers();
    }

    function hex(buf) { return Array.prototype.map.call(new Uint8Array(buf), function (b) { return ('0' + b.toString(16)).slice(-2); }).join(''); }

    function selfFetch(vid) {
      // Privacy: only the first 4 hex chars of SHA-256(videoID) leave the browser.
      try {
        if (!crypto || !crypto.subtle) return;
        crypto.subtle.digest('SHA-256', new TextEncoder().encode(vid)).then(function (d) {
          var prefix = hex(d).slice(0, 4);
          var url = API + '/api/skipSegments/' + prefix + '?categories=' + encodeURIComponent(JSON.stringify(enabledCats())) +
                    '&actionTypes=' + encodeURIComponent('["skip"]');
          return fetch(url, { credentials: 'omit', referrerPolicy: 'no-referrer' }).then(function (r) {
            return r.status === 200 ? r.json() : [];
          }).then(function (all) {
            if (st.vid !== vid || st.pushed) return;
            for (var i = 0; i < all.length; i++) if (all[i].videoID === vid) { accept(all[i].segments); return; }
          });
        }).catch(function () {});
      } catch (e) {}
    }

    function onVideoChange() {
      var vid = vidFromLocation();
      if (vid === st.vid) return;
      st.vid = vid; st.segs = []; st.skipped = {}; st.pushed = false;
      hideButton();
      var b = document.getElementById('kestrel-sb-bar'); if (b) b.remove();
      if (!vid || !cfg.enabled) return;
      // Give the browser (which pushes data natively, immune to page CSP) a moment, then fall back.
      setTimeout(function () { if (st.vid === vid && !st.pushed) selfFetch(vid); }, 1200);
      if (cfg.dearrow) setTimeout(function () { deArrowCurrent(vid); }, 800);
    }

    // ---- DeArrow (optional, best effort): crowd-sourced titles on the watch page --------------
    function deArrowCurrent(vid) {
      try {
        crypto.subtle.digest('SHA-256', new TextEncoder().encode(vid)).then(function (d) {
          return fetch(API + '/api/branding/' + hex(d).slice(0, 4), { credentials: 'omit', referrerPolicy: 'no-referrer' })
            .then(function (r) { return r.status === 200 ? r.json() : {}; })
            .then(function (j) { applyBranding(vid, j && j[vid]); });
        }).catch(function () {});
      } catch (e) {}
    }
    function applyBranding(vid, b) {
      if (!b || st.vid !== vid || !cfg.dearrow) return;
      var t = (b.titles || []).filter(function (x) { return !x.original && (x.locked || x.votes >= 0); })[0];
      if (t && t.title) {
        var title = t.title.replace(/(^|\s)>(\S)/g, '$1$2');
        var el = document.querySelector('h1.ytd-watch-metadata yt-formatted-string, h1.ytd-watch-metadata');
        if (el) el.textContent = title;
        document.title = title + ' - YouTube';
      }
    }

    window.__kestrelSB = {
      setSegments: function (vid, segs) { if (vid === st.vid || !st.vid) { st.pushed = true; if (!st.vid) st.vid = vid; accept(segs); } },
      setBranding: function (vid, b) { applyBranding(vid, b); },
      configure: function (c) { cfg = c || {}; if (!cfg.enabled) { st.segs = []; hideButton(); drawMarkers(); } else if (st.vid) { st.pushed = false; selfFetch(st.vid); } },
      _state: st
    };
    Object.freeze(window.__kestrelSB);

    setInterval(tick, 250);
    setInterval(onVideoChange, 600);                              // catches SPA navigations
    window.addEventListener('yt-navigate-finish', function () { onVideoChange(); setTimeout(drawMarkers, 800); }, true);
    window.addEventListener('popstate', onVideoChange);
    document.addEventListener('durationchange', function () { setTimeout(drawMarkers, 100); }, true);
    document.addEventListener('loadedmetadata', function () { setTimeout(drawMarkers, 200); }, true);
    setInterval(function () { if (st.segs.length && !document.getElementById('kestrel-sb-bar')) drawMarkers(); }, 2000);
  } catch (e) { /* never break the page */ }
})(/*CFG*/{});
