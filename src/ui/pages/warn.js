(function () {
  'use strict';
  var u = new URLSearchParams(location.search).get('u') || '';
  var ok = /^http:\/\/[^\s]+$/i.test(u);
  var host = '';
  if (ok) { try { host = new URL(u).host; } catch (e) { ok = false; } }
  if (!ok) {
    document.getElementById('go').style.display = 'none';
    document.getElementById('err').textContent = 'No valid address was given.';
    return;
  }
  document.getElementById('host').textContent = host;
  document.getElementById('https').textContent = u.replace(/^http:/i, 'https:');
  document.getElementById('go').setAttribute('href', '/proceed?u=' + encodeURIComponent(u));
  document.getElementById('back').addEventListener('click', function (e) {
    if (history.length > 1) { e.preventDefault(); history.back(); }
  });
})();
