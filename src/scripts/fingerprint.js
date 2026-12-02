// Kestrel privacy shims: Global Privacy Control / DNT flags and a light fingerprinting-resistance layer.
// Honest scope: this raises the cost of the most common passive fingerprinting vectors (canvas, WebGL
// vendor strings, core count / memory hints). It is NOT a Tor-grade anti-fingerprinting solution.
(function (CFG) {
  'use strict';
  try {
    if (!CFG || location.hostname === 'kestrel.localhost') return;
    // Sign-in providers: leave the page untouched (risk checks / WebAuthn / canvas probes can hang under shims).
    if (/(^|\.)(live\.com|microsoftonline\.com|microsoft\.com|msauth\.net|msftauth\.net|office\.com|office365\.com|outlook\.com|hotmail\.com|xbox\.com|msn\.com|sharepoint\.com|accounts\.google\.com|accounts\.youtube\.com|apple\.com|icloud\.com|yahoo\.com|aol\.com|proton\.me|protonmail\.com|fastmail\.com|zoho\.com|okta\.com|auth0\.com|onelogin\.com)$/i.test(location.hostname)) return;
    var def = function (obj, name, val) { try { Object.defineProperty(obj, name, { get: function () { return val; }, configurable: true }); } catch (e) {} };

    if (CFG.gpc) {
      def(Navigator.prototype, 'globalPrivacyControl', true);
      def(Navigator.prototype, 'doNotTrack', '1');
    }
    if (!CFG.fp) return;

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
    HTMLCanvasElement.prototype.toDataURL = function () { var c = noisy(this); return tdu.apply(c || this, arguments); };
    var tb = HTMLCanvasElement.prototype.toBlob;
    HTMLCanvasElement.prototype.toBlob = function () { var c = noisy(this); return tb.apply(c || this, arguments); };
    var gid = CanvasRenderingContext2D.prototype.getImageData;
    CanvasRenderingContext2D.prototype.getImageData = function () {
      var r = gid.apply(this, arguments);
      try { var d = r.data, n = Math.min(16, (d.length / 4) | 0); for (var i = 0; i < n; i++) { d[((rnd() * (d.length / 4)) | 0) * 4] ^= 1; } } catch (e) {}
      return r;
    };

    // WebGL: hide the exact GPU vendor/renderer strings.
    function patchGL(proto) {
      if (!proto || !proto.getParameter) return;
      var gp = proto.getParameter;
      proto.getParameter = function (p) {
        if (p === 0x9245) return 'Google Inc.';                       // UNMASKED_VENDOR_WEBGL
        if (p === 0x9246) return 'ANGLE (Generic Renderer)';          // UNMASKED_RENDERER_WEBGL
        return gp.apply(this, arguments);
      };
    }
    patchGL(window.WebGLRenderingContext && WebGLRenderingContext.prototype);
    patchGL(window.WebGL2RenderingContext && WebGL2RenderingContext.prototype);

    // Audio fingerprint noise.
    if (window.AnalyserNode) {
      var gff = AnalyserNode.prototype.getFloatFrequencyData;
      AnalyserNode.prototype.getFloatFrequencyData = function (a) { gff.apply(this, arguments); try { for (var i = 0; i < a.length; i += 8) a[i] += (rnd() - 0.5) * 1e-4; } catch (e) {} };
    }
    if (window.AudioBuffer) {
      var seen = new WeakSet(), gcd = AudioBuffer.prototype.getChannelData;
      AudioBuffer.prototype.getChannelData = function () {
        var a = gcd.apply(this, arguments);
        if (!seen.has(a)) { seen.add(a); try { for (var i = 0; i < a.length; i += 127) a[i] += (rnd() - 0.5) * 1e-7; } catch (e) {} }
        return a;
      };
    }
  } catch (e) { /* never break the page */ }
})(/*CFG*/{});
