(function () {
  'use strict';
  function $(s) { return document.querySelector(s); }
  function pill(kind, text) { var s = document.createElement('span'); s.className = 'pill ' + kind; s.textContent = text; return s; }
  function tr(cells) {
    var r = document.createElement('tr');
    cells.forEach(function (c) { var d = document.createElement('td'); if (c instanceof Node) d.appendChild(c); else d.textContent = c; r.appendChild(d); });
    return r;
  }
  function withTimeout(p, ms, what) {
    return new Promise(function (res, rej) {
      var t = setTimeout(function () { rej(new Error(what + ' timed out')); }, ms);
      p.then(function (v) { clearTimeout(t); res(v); }, function (e) { clearTimeout(t); rej(e); });
    });
  }
  var VIDEO = [{ contentType: 'video/mp4; codecs="avc1.42E01E"' }];
  var AUDIO = [{ contentType: 'audio/mp4; codecs="mp4a.40.2"' }];
  function cfg(robust) {
    var v = VIDEO.map(function (x) { var o = { contentType: x.contentType }; if (robust) o.robustness = robust; return o; });
    var a = AUDIO.map(function (x) { var o = { contentType: x.contentType }; if (robust) o.robustness = robust; return o; });
    return [{ initDataTypes: ['cenc'], videoCapabilities: v, audioCapabilities: a, distinctiveIdentifier: 'optional', persistentState: 'optional', sessionTypes: ['temporary'] }];
  }
  function psshWidevine() {
    // PSSH box, Widevine system ID, minimal protobuf (one all-zero key id).
    var sys = [0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d, 0x21, 0xed];
    var data = [0x12, 0x10]; for (var i = 0; i < 16; i++) data.push(i + 1);
    var size = 4 + 4 + 4 + 16 + 4 + data.length;
    var b = new Uint8Array(size), dv = new DataView(b.buffer), o = 0;
    dv.setUint32(o, size); o += 4; b.set([0x70, 0x73, 0x73, 0x68], o); o += 4; dv.setUint32(o, 0); o += 4;
    b.set(sys, o); o += 16; dv.setUint32(o, data.length); o += 4; b.set(data, o);
    return b;
  }
  function licenseTest(keySystem, robust, initDataType, initData) {
    return navigator.requestMediaKeySystemAccess(keySystem, cfg(robust)).then(function (access) {
      return access.createMediaKeys();
    }).then(function (keys) {
      var session = keys.createSession('temporary');
      var got = new Promise(function (res, rej) {
        session.addEventListener('message', function (ev) { res(ev.messageType + ' (' + ev.message.byteLength + ' bytes)'); });
        setTimeout(function () { rej(new Error('no message from the CDM')); }, 6000);
      });
      return session.generateRequest(initDataType, initData).then(function () { return got; }).then(function (r) { try { session.close(); } catch (e) { /* ignore */ } return r; });
    });
  }
  var env = $('#env');
  env.appendChild(tr(['Secure context', window.isSecureContext ? pill('pass', 'yes') : pill('fail', 'no')]));
  env.appendChild(tr(['EME available', navigator.requestMediaKeySystemAccess ? pill('pass', 'yes') : pill('fail', 'no')]));
  env.appendChild(tr(['User agent', navigator.userAgent]));
  try { var ch = navigator.userAgentData; if (ch && ch.brands) env.appendChild(tr(['Client hints brands', ch.brands.map(function (b) { return b.brand + ' ' + b.version; }).join(', ')])); } catch (e) { /* ignore */ }

  var widevineOk = false, results = {};
  async function run() {
    if (!navigator.requestMediaKeySystemAccess) {
      $('#verdict').textContent = 'FAIL: this runtime has no EME support';
      $('#verdict-sub').textContent = 'navigator.requestMediaKeySystemAccess is missing. Repair or reinstall the Evergreen WebView2 Runtime.';
      return;
    }
    var ks = $('#ks');
    var systems = [
      ['com.widevine.alpha', 'Widevine', function () { return licenseTest('com.widevine.alpha', 'SW_SECURE_CRYPTO', 'cenc', psshWidevine()); }],
      ['com.microsoft.playready.recommendation', 'PlayReady (SL3000)', null],
      ['com.microsoft.playready', 'PlayReady', null],
      ['org.w3.clearkey', 'ClearKey (built-in test system)', function () {
        var id = btoa(String.fromCharCode.apply(null, new Uint8Array(16))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
        return licenseTest('org.w3.clearkey', '', 'keyids', new TextEncoder().encode(JSON.stringify({ kids: [id] })));
      }]
    ];
    for (var i = 0; i < systems.length; i++) {
      var s = systems[i], detail = '', kind = 'fail', label = 'unavailable';
      try {
        await withTimeout(navigator.requestMediaKeySystemAccess(s[0], cfg(s[0] === 'com.widevine.alpha' ? 'SW_SECURE_CRYPTO' : '')), 8000, 'access request');
        kind = 'pass'; label = 'available'; detail = 'Key system is exposed.';
        if (s[2]) {
          try { var r = await withTimeout(s[2](), 9000, 'license request'); detail = 'CDM answered: ' + r; if (s[0] === 'com.widevine.alpha') widevineOk = true; }
          catch (e) { kind = 'warn'; label = 'exposed, CDM silent'; detail = String(e && e.message || e); }
        } else { detail = 'Exposed (no generic license test for this system).'; }
      } catch (e) { detail = String(e && e.message || e); }
      results[s[0]] = kind;
      ks.appendChild(tr([s[1] + ' (' + s[0] + ')', pill(kind, label), detail]));
    }
    var levels = [
      ['SW_SECURE_CRYPTO', 'L3: software decryption, the usual level here'],
      ['SW_SECURE_DECODE', 'Software secure decode'],
      ['HW_SECURE_CRYPTO', 'L2-class: hardware crypto'],
      ['HW_SECURE_DECODE', 'L1-class: hardware decode'],
      ['HW_SECURE_ALL', 'L1: full hardware path (needed for HD/4K on many services)']
    ];
    var rob = $('#rob');
    for (var j = 0; j < levels.length; j++) {
      var ok = false, msg = '';
      try { await withTimeout(navigator.requestMediaKeySystemAccess('com.widevine.alpha', cfg(levels[j][0])), 6000, 'request'); ok = true; msg = levels[j][1]; }
      catch (e) { msg = 'Not supported'; }
      rob.appendChild(tr([levels[j][0], ok ? pill('pass', 'supported') : pill('skip', 'no'), msg]));
    }
    var v = $('#verdict'), sub = $('#verdict-sub');
    if (widevineOk) {
      v.textContent = 'PASS: Widevine is working'; v.style.color = 'var(--ok)';
      sub.textContent = 'The CDM loaded and produced a license request. Streaming quality still depends on each service and on the robustness levels listed below.';
    } else if (results['com.widevine.alpha'] === 'pass' || results['com.widevine.alpha'] === 'warn') {
      v.textContent = 'PARTIAL: Widevine is exposed but did not respond'; v.style.color = 'var(--warn)';
      sub.textContent = 'The key system exists but the module did not answer a license request. Repair the Evergreen WebView2 Runtime and reboot.';
    } else {
      v.textContent = 'FAIL: Widevine is not available'; v.style.color = 'var(--bad)';
      sub.textContent = 'Install or repair the Evergreen WebView2 Runtime (not Fixed Version) and make sure the PC has internet access once so the runtime can fetch its components. Services such as Netflix may still require a different browser.';
    }
  }
  run().catch(function (e) { $('#verdict').textContent = 'Test error: ' + (e && e.message || e); });
})();
