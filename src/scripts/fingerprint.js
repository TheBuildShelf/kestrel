// Kestrel privacy shims: Global Privacy Control / DNT flags and a light fingerprinting-resistance layer.
// Honest scope: this raises the cost of the most common passive fingerprinting vectors (canvas, WebGL
// vendor strings, core count / memory hints). It is NOT a Tor-grade anti-fingerprinting solution.
(function (CFG) {
  'use strict';
  try {
    if (!CFG || location.hostname === 'kestrel.localhost') return;
    // Login / anti-bot sites (kept in step with urls::is_compat_host in the app): leave the page untouched,
    // because their integrity checks reject pages whose built-in APIs have been altered ("browser not supported").
    if (/(^|\.)(live\.com|microsoftonline\.com|microsoft\.com|msauth\.net|msftauth\.net|office\.com|office365\.com|outlook\.com|hotmail\.com|xbox\.com|xboxlive\.com|msn\.com|sharepoint\.com|accounts\.google\.com|accounts\.youtube\.com|apple\.com|icloud\.com|yahoo\.com|aol\.com|proton\.me|protonmail\.com|fastmail\.com|zoho\.com|okta\.com|auth0\.com|onelogin\.com|hcaptcha\.com|arkoselabs\.com|challenges\.cloudflare\.com|recaptcha\.net|twitch\.tv|twitchcdn\.net|ttvnw\.net|jtvnw\.net|kick\.com|discord\.com|discordapp\.com|github\.com|reddit\.com|amazon\.com|paypal\.com|steampowered\.com|steamcommunity\.com|spotify\.com|netflix\.com|tiktok\.com|instagram\.com|facebook\.com|x\.com|twitter\.com|linkedin\.com|epicgames\.com|roblox\.com|ea\.com|ubisoft\.com|battle\.net|blizzard\.com|google\.com|youtube\.com|minecraft\.net|voicemod\.net)$/i.test(location.hostname)) return;
    // Make every function we replace report itself as native code, so integrity checks that print
    // Function.prototype.toString() or compare names do not see a tampered browser.
    var fts = Function.prototype.toString, nat = new WeakMap();
    var tsm = function toString() { var o = nat.get(this); return o !== undefined ? o : fts.call(this); };
    nat.set(tsm, fts.call(fts));
    try { Object.defineProperty(Function.prototype, 'toString', { value: tsm, configurable: true, writable: true }); } catch (e) {}
    function mask(fn, orig, label) {
      try {
        nat.set(fn, orig ? fts.call(orig) : 'function ' + label + '() { [native code] }');
        if (orig) Object.defineProperty(fn, 'name', { value: orig.name, configurable: true });
      } catch (e) {}
      return fn;
    }
    var def = function (obj, name, val) {
      try { Object.defineProperty(obj, name, { get: mask(function () { return val; }, null, 'get ' + name), configurable: true }); } catch (e) {}
    };

    if (CFG.gpc) {
      def(Navigator.prototype, 'globalPrivacyControl', true);
      def(Navigator.prototype, 'doNotTrack', '1');
    }
    if (!CFG.fp) return;
    // Per-site switch from the site panel (host list is baked in when the tab's webview is created).
    if (CFG.fp_off && CFG.fp_off.indexOf(location.hostname.replace(/^www\./, '').toLowerCase()) >= 0) return;

    // Per-session seed: noise is stable inside one browser session (sites keep working) but differs across sessions.
    var seed = (crypto.getRandomValues(new Uint32Array(1))[0] | 0) || 1;
    function rnd() { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; return (seed >>> 0) / 4294967296; }

    def(Navigator.prototype, 'hardwareConcurrency', Math.min(navigator.hardwareConcurrency || 4, 4));
    if ('deviceMemory' in navigator) def(Navigator.prototype, 'deviceMemory', Math.min(navigator.deviceMemory || 8, 8));

    // Canvas read-back noise (flip the low bit of a handful of channel values).
    function noisy(canvas) {
      try {
        var w = canvas.width, h = canvas.height;
        if (!w || !h || w * h > 4000 * 4000) return null;
        var c = document.createElement('canvas'); c.width = w; c.height = h;
        var x = c.getContext('2d'); if (!x) return null;
        x.drawImage(canvas, 0, 0);
        var img = x.getImageData(0, 0, w, h), d = img.data, n = Math.min(64, (d.length / 4) | 0);
        for (var i = 0; i < n; i++) { var p = ((rnd() * (d.length / 4)) | 0) * 4 + ((rnd() * 3) | 0); d[p] ^= 1; }
        x.putImageData(img, 0, 0);
        return c;
      } catch (e) { return null; }
    }
    var tdu = HTMLCanvasElement.prototype.toDataURL;
    HTMLCanvasElement.prototype.toDataURL = mask(function () { var c = noisy(this); return tdu.apply(c || this, arguments); }, tdu);
    var tb = HTMLCanvasElement.prototype.toBlob;
    HTMLCanvasElement.prototype.toBlob = mask(function () { var c = noisy(this); return tb.apply(c || this, arguments); }, tb);
    var gid = CanvasRenderingContext2D.prototype.getImageData;
    CanvasRenderingContext2D.prototype.getImageData = mask(function () {
      var r = gid.apply(this, arguments);
      try { var d = r.data, n = Math.min(16, (d.length / 4) | 0); for (var i = 0; i < n; i++) { d[((rnd() * (d.length / 4)) | 0) * 4] ^= 1; } } catch (e) {}
      return r;
    }, gid);

    // WebGL: hide the exact GPU vendor/renderer strings.
    function patchGL(proto) {
      if (!proto || !proto.getParameter) return;
      var gp = proto.getParameter;
      proto.getParameter = mask(function (p) {
        if (p === 0x9245) return 'Google Inc.';                       // UNMASKED_VENDOR_WEBGL
        if (p === 0x9246) return 'ANGLE (Generic Renderer)';          // UNMASKED_RENDERER_WEBGL
        return gp.apply(this, arguments);
      }, gp);
    }
    patchGL(window.WebGLRenderingContext && WebGLRenderingContext.prototype);
    patchGL(window.WebGL2RenderingContext && WebGL2RenderingContext.prototype);

    // Audio fingerprint noise.
    if (window.AnalyserNode) {
      var gff = AnalyserNode.prototype.getFloatFrequencyData;
      AnalyserNode.prototype.getFloatFrequencyData = mask(function (a) { gff.apply(this, arguments); try { for (var i = 0; i < a.length; i += 8) a[i] += (rnd() - 0.5) * 1e-4; } catch (e) {} }, gff);
    }
    if (window.AudioBuffer) {
      var seen = new WeakSet(), gcd = AudioBuffer.prototype.getChannelData;
      AudioBuffer.prototype.getChannelData = mask(function () {
        var a = gcd.apply(this, arguments);
        if (!seen.has(a)) { seen.add(a); try { for (var i = 0; i < a.length; i += 127) a[i] += (rnd() - 0.5) * 1e-7; } catch (e) {} }
        return a;
      }, gcd);
    }
  } catch (e) { /* never break the page */ }
})(/*CFG*/{});
