(function () {
  'use strict';
  var D = {};
  try { D = JSON.parse(document.getElementById('data').textContent) || {}; } catch (e) { D = {}; }
  if (D.accent && /^#[0-9a-fA-F]{6}$/.test(D.accent)) document.documentElement.style.setProperty('--accent', D.accent);
  var tpl = typeof D.search === 'string' && D.search.indexOf('%s') > -1 ? D.search : 'https://duckduckgo.com/?q=%s';
  var q = document.getElementById('q');
  document.getElementById('f').addEventListener('submit', function (e) {
    e.preventDefault();
    var t = q.value.trim();
    if (!t) return;
    var target;
    if (/^https?:\/\//i.test(t)) target = t;
    else if (!/\s/.test(t) && /^[^\s\/]+\.[^\s\/]{2,}([\/?#].*)?$/.test(t)) target = 'https://' + t;
    else target = tpl.replace('%s', encodeURIComponent(t));
    location.href = target;
  });
  var box = document.getElementById('dials');
  (D.dials || []).forEach(function (d) {
    if (!d || !/^https?:\/\//i.test(d.url || '')) return;
    var a = document.createElement('a');
    a.href = d.url;
    var tile = document.createElement('span');
    tile.className = 'tile';
    tile.textContent = ((d.title || d.url).replace(/^https?:\/\//, '')[0] || '?').toUpperCase();
    var nm = document.createElement('span');
    nm.className = 'nm';
    nm.textContent = d.title || d.url;
    a.appendChild(tile); a.appendChild(nm);
    box.appendChild(a);
  });
  q.focus();
})();
