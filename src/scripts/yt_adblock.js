// Kestrel YouTube ad layer: (1) strip ad fields from player responses before the player sees them,
// (2) hide ad containers, (3) if an ad still starts, mute + fast-forward it and press "Skip".
(function (CFG) {
  'use strict';
  try {
    if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) return;
    if (!CFG || !CFG.enabled || window.__kestrelYT) return;
    window.__kestrelYT = true;

    var DROP = ['adPlacements', 'playerAds', 'adSlots', 'adBreakParams', 'adBreakHeartbeatParams'];
    function prune(o, depth) {
      if (window.__kestrelOff) return o;            // per-site toggle (set by the browser)
      if (!o || typeof o !== 'object' || depth > 4) return o;
      for (var i = 0; i < DROP.length; i++) { if (DROP[i] in o) { try { delete o[DROP[i]]; } catch (e) {} } }
      if (o.playerResponse) prune(o.playerResponse, depth + 1);
      if (o.response) prune(o.response, depth + 1);
      if (Array.isArray(o)) { for (var j = 0; j < o.length && j < 8; j++) prune(o[j], depth + 1); }
      return o;
    }
    function looksLikePlayer(v) {
      return v && typeof v === 'object' && (v.adPlacements || v.playerAds || v.adSlots ||
        (v.playerResponse && (v.playerResponse.adPlacements || v.playerResponse.playerAds)) ||
        (v.streamingData && v.videoDetails));
    }

    var _parse = JSON.parse;
    JSON.parse = function (text, reviver) {
      var v = _parse.call(this, text, reviver);
      try { if (looksLikePlayer(v)) prune(v, 0); } catch (e) {}
      return v;
    };
    if (window.Response && Response.prototype.json) {
      var _json = Response.prototype.json;
      Response.prototype.json = function () {
        var url = this.url || '';
        return _json.call(this).then(function (v) {
          try { if (/\/youtubei\/v1\/(player|next|get_watch|reel)/.test(url)) prune(v, 0); } catch (e) {}
          return v;
        });
      };
    }
    var _pr;
    try {
      Object.defineProperty(window, 'ytInitialPlayerResponse', {
        configurable: true,
        get: function () { return _pr; },
        set: function (v) { try { prune(v, 0); } catch (e) {} _pr = v; }
      });
    } catch (e) {}

    // Hide ad containers (adopted stylesheet => not subject to page CSP).
    try {
      var css = '#player-ads,#masthead-ad,ytd-ad-slot-renderer,ytd-in-feed-ad-layout-renderer,ytd-banner-promo-renderer,' +
        'ytd-statement-banner-renderer,ytd-promoted-sparkles-web-renderer,ytd-display-ad-renderer,ytd-promoted-video-renderer,' +
        'ytd-companion-slot-renderer,.ytp-ad-overlay-container,.ytp-ad-image-overlay,ytd-engagement-panel-section-list-renderer[target-id="engagement-panel-ads"],' +
        'ytd-enforcement-message-view-model,tp-yt-paper-dialog:has(ytd-enforcement-message-view-model){display:none!important}';
      var sh = new CSSStyleSheet(); sh.replaceSync(css);
      document.adoptedStyleSheets = [].concat(Array.from(document.adoptedStyleSheets || []), [sh]);
    } catch (e) {}

    var wasAd = false, prevMuted = false, prevRate = 1;
    setInterval(function () {
      if (window.__kestrelOff) return;
      var p = document.getElementById('movie_player');
      if (!p) return;
      var v = p.querySelector('video.html5-main-video') || document.querySelector('video');
      if (!v) return;
      var ad = p.classList.contains('ad-showing') || p.classList.contains('ad-interrupting');
      if (ad) {
        if (!wasAd) { prevMuted = v.muted; prevRate = v.playbackRate > 2 ? 1 : v.playbackRate; wasAd = true; }
        var btn = p.querySelector('.ytp-skip-ad-button,.ytp-ad-skip-button,.ytp-ad-skip-button-modern,.ytp-ad-skip-button-container button');
        if (btn) { try { btn.click(); } catch (e) {} }
        v.muted = true;
        try { v.playbackRate = 16; } catch (e) {}
        if (isFinite(v.duration) && v.duration > 0 && v.currentTime < v.duration - 0.1) { try { v.currentTime = v.duration; } catch (e) {} }
        var close = document.querySelector('.ytp-ad-overlay-close-button');
        if (close) { try { close.click(); } catch (e) {} }
      } else if (wasAd) {
        wasAd = false; v.muted = prevMuted; try { v.playbackRate = prevRate; } catch (e) {}
      }
      // "Ad blockers violate YouTube's ToS" wall: remove it and resume.
      var wall = document.querySelector('ytd-enforcement-message-view-model');
      if (wall) {
        var dlg = wall.closest('tp-yt-paper-dialog'); if (dlg) dlg.remove();
        document.body && (document.body.style.overflow = '');
        document.documentElement.style.overflow = '';
        if (v.paused && !v.ended) { try { v.play(); } catch (e) {} }
      }
    }, 150);
  } catch (e) { /* never break the page */ }
})(/*CFG*/{});
