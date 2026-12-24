/**
 * VidGrab Chrome-Parity Document-Start Runtime:
 *  1. Clean Chrome browser surface parity (window.chrome, zero enumerable globals, native toString).
 *  2. Early fetch() & XMLHttpRequest media + volatile Bearer/header sniffing (HLS/DASH/MP4/CDNs).
 *  3. Subtle, closed Shadow-DOM corner download overlay anchored cleanly to active <video> players.
 */
(function () {
  'use strict';

  const GUARD = Symbol.for('vg.chrome.ext.v2');
  if (window[GUARD]) return;
  try {
    Object.defineProperty(window, GUARD, { value: true, enumerable: false, configurable: false });
  } catch (_) {
    window[GUARD] = true;
  }

  // 1. Clean Chrome browser JS surface parity (standard Chrome Mobile window.chrome shape).
  try {
    if (typeof window.chrome === 'undefined') {
      const chromeObj = {
        app: {
          isInstalled: false,
          InstallState: { DISABLED: 'disabled', INSTALLED: 'installed', NOT_INSTALLED: 'not_installed' },
          RunningState: { CANNOT_RUN: 'cannot_run', READY_TO_RUN: 'ready_to_run', RUNNING: 'running' }
        },
        csi: function csi() { return {}; },
        loadTimes: function loadTimes() { return {}; }
      };
      Object.defineProperty(window, 'chrome', {
        value: chromeObj,
        writable: true,
        enumerable: true,
        configurable: true
      });
    }
  } catch (_) {}

  const bridge = window.__vgNativeBridge;
  if (!bridge) return;

  // Hide the bridge reference from casual Object.keys(window) enumeration if possible.
  try {
    const desc = Object.getOwnPropertyDescriptor(window, '__vgNativeBridge');
    if (!desc || desc.configurable) {
      Object.defineProperty(window, '__vgNativeBridge', {
        value: bridge,
        enumerable: false,
        configurable: true,
        writable: false
      });
    }
  } catch (_) {}

  // Preserve native-looking Function.prototype.toString for wrapped browser APIs.
  const nativeStrings = new WeakMap();
  const origFnToString = Function.prototype.toString;
  function maskNative(fn, name) {
    nativeStrings.set(fn, 'function ' + name + '() { [native code] }');
    return fn;
  }
  try {
    const wrappedToString = function toString() {
      if (nativeStrings.has(this)) return nativeStrings.get(this);
      return origFnToString.apply(this, arguments);
    };
    nativeStrings.set(wrappedToString, 'function toString() { [native code] }');
    Object.defineProperty(Function.prototype, 'toString', {
      value: wrappedToString,
      writable: true,
      configurable: true
    });
  } catch (_) {}

  const SITES = [
    'youtube.com', 'youtu.be', 'vimeo.com', 'dailymotion.com', 'twitch.tv',
    'twitter.com', 'x.com', 'reddit.com', 'facebook.com', 'instagram.com',
    'tiktok.com', 'bilibili.com', 'soundcloud.com', 'bandcamp.com'
  ];
  const IGNORED_PREFIXES = [
    'accounts.', 'auth.', 'login.', 'consent.', 'oauth.', 'static.', 'staticxx.',
    'pixel.', 'ads.', 'adservice.', 'studio.', 'platform.', 'apis.', 'ogs.', 'notifications.'
  ];
  const AUTH_HEADER_RE = /^(authorization|x-.*(?:auth|token|key|session)|origin|referer)$/i;

  function httpUrl(value) {
    if (typeof value !== 'string' || !value || value.length > 16384) return null;
    try {
      const parsed = new URL(value, (document && document.baseURI) || location.href);
      return (parsed.protocol === 'http:' || parsed.protocol === 'https:') ? parsed : null;
    } catch (_) {
      return null;
    }
  }

  function youtubeVideoId(url) {
    const parsed = httpUrl(url);
    if (!parsed) return null;
    const host = parsed.hostname.toLowerCase();
    if (host === 'youtu.be') {
      const seg = parsed.pathname.split('/').filter(Boolean)[0] || '';
      return /^[A-Za-z0-9_-]{1,64}$/.test(seg) ? seg : null;
    }
    if ([
      'youtube.com', 'www.youtube.com', 'm.youtube.com', 'music.youtube.com',
      'youtube-nocookie.com', 'www.youtube-nocookie.com'
    ].includes(host)) {
      if (parsed.pathname === '/watch') {
        const v = parsed.searchParams.get('v') || '';
        return /^[A-Za-z0-9_-]{1,64}$/.test(v) ? v : null;
      }
      const m = /^\/(?:shorts|live|embed|v)\/([A-Za-z0-9_-]{1,64})/.exec(parsed.pathname);
      return m ? m[1] : null;
    }
    return null;
  }

  function cleanTitle(raw, url) {
    let text = typeof raw === 'string' ? raw.replace(/\s+/g, ' ').trim() : '';
    if (!text) return '';
    text = text.replace(/^\(\d+\)\s+/, '');
    const host = httpUrl(url)?.hostname.toLowerCase() || '';
    if (host.includes('youtube.com') || host === 'youtu.be') {
      text = text.replace(/\s+-\s+YouTube(?:\s+Music)?$/i, '').trim();
    } else if (host.includes('vimeo.com')) {
      text = text.replace(/\s+on\s+Vimeo$/i, '').trim();
    } else if (host.includes('twitch.tv')) {
      text = text.replace(/\s+-\s+Twitch$/i, '').trim();
    }
    return text.slice(0, 512);
  }

  function currentTitle(fallback) {
    if (youtubeVideoId(location.href) && document) {
      const h = document.querySelector('h2.slim-video-information-title, ytd-watch-metadata h1, h1.ytd-watch-metadata, .slim-video-metadata-header h2');
      const txt = h && h.textContent ? h.textContent.replace(/\s+/g, ' ').trim() : '';
      if (txt) return txt.slice(0, 512);
    }
    const dt = (document && document.title) || '';
    return cleanTitle(dt, location.href) || dt || fallback || 'Media';
  }

  function normalizeMime(val) {
    if (typeof val !== 'string') return '';
    return val.split(';')[0].trim().toLowerCase();
  }

  function classifyMedia(url, mime) {
    const parsed = httpUrl(url);
    if (!parsed) return null;
    const path = parsed.pathname.toLowerCase();
    const m = normalizeMime(mime);
    if (['application/vnd.apple.mpegurl', 'application/x-mpegurl', 'audio/mpegurl', 'audio/x-mpegurl'].includes(m) || path.endsWith('.m3u8')) {
      return 'hls';
    }
    if (m === 'application/dash+xml' || path.endsWith('.mpd')) {
      return 'dash';
    }
    if (m.startsWith('audio/') || /\.(?:mp3|wav|ogg|m4a|flac|aac|opus|weba)$/.test(path)) {
      return 'audio';
    }
    if (m.startsWith('video/') || /\.(?:mp4|webm|mov|m4v|mkv|avi|ogv)$/.test(path)) {
      return 'video';
    }
    return null;
  }

  function isKnownPage(url) {
    const parsed = httpUrl(url);
    if (!parsed) return false;
    const host = parsed.hostname.toLowerCase();
    if (IGNORED_PREFIXES.some(p => host.startsWith(p))) return false;
    if (host === 'youtube.com' || host.endsWith('.youtube.com') || host === 'youtu.be') {
      if (youtubeVideoId(url)) return true;
      return parsed.pathname === '/playlist' && Boolean(parsed.searchParams.get('list'));
    }
    if (!SITES.some(s => host === s || host.endsWith('.' + s))) return false;
    return parsed.pathname.length > 1 || parsed.search.length > 1;
  }

  function reportCandidate(url, kind, mime, source, title, headers) {
    if (!url || url.startsWith('blob:') || url.startsWith('data:')) return;
    const parsed = httpUrl(url);
    if (!parsed) return;
    try {
      bridge.onMediaDetected(JSON.stringify({
        media_url: parsed.href,
        page_url: location.href,
        title: cleanTitle(title || currentTitle('Media'), location.href),
        kind: kind || 'video',
        mime: normalizeMime(mime),
        source: source || 'element',
        headers: headers || {}
      }));
    } catch (_) {}
  }

  function reportAuthHeaders(url, headers) {
    if (!url || !headers || Object.keys(headers).length === 0) return;
    const parsed = httpUrl(url);
    if (!parsed) return;
    try {
      bridge.onAuthHeaders(JSON.stringify({
        url: parsed.href,
        page_url: location.href,
        headers: headers
      }));
    } catch (_) {}
  }

  function extractAuthHeaders(inputHeaders) {
    const out = {};
    if (!inputHeaders) return out;
    try {
      if (typeof Headers !== 'undefined' && inputHeaders instanceof Headers) {
        inputHeaders.forEach((v, k) => {
          if (AUTH_HEADER_RE.test(k) && v) out[k] = String(v).slice(0, 4096);
        });
      } else if (Array.isArray(inputHeaders)) {
        for (const pair of inputHeaders) {
          if (pair && pair.length >= 2 && AUTH_HEADER_RE.test(String(pair[0]))) {
            out[String(pair[0])] = String(pair[1]).slice(0, 4096);
          }
        }
      } else if (typeof inputHeaders === 'object') {
        for (const k of Object.keys(inputHeaders)) {
          if (AUTH_HEADER_RE.test(k) && inputHeaders[k]) {
            out[k] = String(inputHeaders[k]).slice(0, 4096);
          }
        }
      }
    } catch (_) {}
    return out;
  }

  // 2. Document-start fetch() hook
  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {
    window.fetch = maskNative(function fetch(input, init) {
      const reqUrl = typeof input === 'string' ? input : (input && input.url) || '';
      const captured = Object.assign(
        {},
        input && input.headers ? extractAuthHeaders(input.headers) : {},
        init && init.headers ? extractAuthHeaders(init.headers) : {}
      );
      if (Object.keys(captured).length > 0) {
        reportAuthHeaders(reqUrl, captured);
      }
      const p = origFetch.apply(this, arguments);
      p.then(resp => {
        try {
          const finalUrl = resp.url || reqUrl;
          const ct = resp.headers ? resp.headers.get('content-type') : '';
          const kind = classifyMedia(finalUrl, ct);
          if (kind) {
            reportCandidate(finalUrl, kind, ct, 'request', currentTitle('Stream'), captured);
          }
        } catch (_) {}
      }).catch(() => {});
      return p;
    }, 'fetch');
  }

  // 3. Document-start XMLHttpRequest hook
  const xhrMeta = new WeakMap();
  const origOpen = XMLHttpRequest.prototype.open;
  const origSetHeader = XMLHttpRequest.prototype.setRequestHeader;
  const origSend = XMLHttpRequest.prototype.send;

  XMLHttpRequest.prototype.open = maskNative(function open(method, url) {
    xhrMeta.set(this, { url: url, headers: {} });
    return origOpen.apply(this, arguments);
  }, 'open');

  XMLHttpRequest.prototype.setRequestHeader = maskNative(function setRequestHeader(name, value) {
    const meta = xhrMeta.get(this);
    if (meta && AUTH_HEADER_RE.test(String(name))) {
      meta.headers[String(name)] = String(value).slice(0, 4096);
    }
    return origSetHeader.apply(this, arguments);
  }, 'setRequestHeader');

  XMLHttpRequest.prototype.send = maskNative(function send() {
    const meta = xhrMeta.get(this);
    const reqUrl = meta ? meta.url : '';
    const headers = meta ? meta.headers : {};
    if (reqUrl && Object.keys(headers).length > 0) {
      reportAuthHeaders(reqUrl, headers);
    }
    this.addEventListener('readystatechange', function () {
      if (this.readyState >= 2) {
        try {
          const finalUrl = this.responseURL || reqUrl;
          const ct = this.getResponseHeader('content-type') || '';
          const kind = classifyMedia(finalUrl, ct);
          if (kind) {
            reportCandidate(finalUrl, kind, ct, 'request', currentTitle('Stream'), headers);
          }
        } catch (_) {}
      }
    });
    return origSend.apply(this, arguments);
  }, 'send');

  // 4. DOM media scan + Subtle closed Shadow-DOM <video> corner overlay
  let scanTimer = null;
  let lastUrl = location.href;
  let overlayHost = null;
  let overlayBtn = null;
  let overlayTargetVideo = null;
  let overlayDimTimer = null;
  const dismissedVideos = new WeakSet();

  function isOverlayAllowed() {
    try {
      return typeof bridge.isPageOverlayEnabled === 'function' ? Boolean(bridge.isPageOverlayEnabled()) : true;
    } catch (_) {
      return true;
    }
  }

  function hideVideoOverlay() {
    if (overlayHost) {
      overlayHost.style.display = 'none';
    }
  }

  function ensureVideoOverlay() {
    if (overlayHost && overlayHost.isConnected) return;
    if (!document || !document.documentElement) return;
    try {
      const host = document.createElement('span');
      host.style.cssText = 'all:initial;position:fixed;z-index:2147483640;pointer-events:none;display:none;top:0;left:0;';
      const shadow = host.attachShadow({ mode: 'closed' });
      const style = document.createElement('style');
      style.textContent = [
        '.vg-wrap{display:inline-flex;align-items:center;gap:2px;pointer-events:auto;',
        'background:rgba(17,20,28,0.82);backdrop-filter:blur(8px);-webkit-backdrop-filter:blur(8px);',
        'border:1px solid rgba(124,134,255,0.48);border-radius:999px;padding:3px 4px 3px 9px;',
        'box-shadow:0 4px 14px rgba(0,0,0,0.42);font-family:system-ui,-apple-system,sans-serif;',
        'transition:opacity 240ms ease,transform 160ms ease;user-select:none;-webkit-tap-highlight-color:transparent;}',
        '.vg-wrap.dim{opacity:0.56;}',
        '.vg-act{display:inline-flex;align-items:center;gap:5px;border:0;background:transparent;',
        'color:#EEF1F8;font-size:11px;font-weight:600;letter-spacing:0.01em;padding:2px 4px 2px 0;cursor:pointer;}',
        '.vg-act svg{width:13px;height:13px;fill:#8F98FF;flex-shrink:0;}',
        '.vg-x{display:inline-flex;align-items:center;justify-content:center;width:18px;height:18px;',
        'border:0;border-radius:999px;background:rgba(255,255,255,0.08);color:#9AA5BE;',
        'font-size:12px;line-height:1;padding:0;cursor:pointer;}'
      ].join('');

      const wrap = document.createElement('div');
      wrap.className = 'vg-wrap';

      const act = document.createElement('button');
      act.type = 'button';
      act.className = 'vg-act';
      act.setAttribute('aria-label', 'Download with VidGrab');
      const svgNs = 'http://www.w3.org/2000/svg';
      const svg = document.createElementNS(svgNs, 'svg');
      svg.setAttribute('viewBox', '0 0 24 24');
      const path = document.createElementNS(svgNs, 'path');
      path.setAttribute('d', 'M5 20h14v-2H5v2zM19 9h-4V3H9v6H5l7 7 7-7z');
      svg.appendChild(path);
      const lbl = document.createElement('span');
      lbl.textContent = 'Save';
      act.appendChild(svg);
      act.appendChild(lbl);
      act.addEventListener('click', function (ev) {
        ev.preventDefault();
        ev.stopPropagation();
        wrap.classList.remove('dim');
        const vid = overlayTargetVideo;
        let mediaUrl = '';
        if (vid) {
          const candidates = [vid.currentSrc, vid.getAttribute('src')];
          const srcs = vid.querySelectorAll('source');
          for (let i = 0; i < srcs.length; i++) candidates.push(srcs[i].getAttribute('src'));
          for (const c of candidates) {
            if (c && !c.startsWith('blob:') && !c.startsWith('data:')) {
              const p = httpUrl(c);
              if (p) { mediaUrl = p.href; break; }
            }
          }
        }
        try {
          bridge.onVideoOverlayClicked(JSON.stringify({
            media_url: mediaUrl,
            page_url: location.href,
            title: currentTitle('Video')
          }));
        } catch (_) {}
      });

      const closeBtn = document.createElement('button');
      closeBtn.type = 'button';
      closeBtn.className = 'vg-x';
      closeBtn.setAttribute('aria-label', 'Hide overlay');
      closeBtn.textContent = '\u00D7';
      closeBtn.addEventListener('click', function (ev) {
        ev.preventDefault();
        ev.stopPropagation();
        if (overlayTargetVideo) dismissedVideos.add(overlayTargetVideo);
        hideVideoOverlay();
      });

      wrap.appendChild(act);
      wrap.appendChild(closeBtn);
      shadow.appendChild(style);
      shadow.appendChild(wrap);
      document.documentElement.appendChild(host);
      overlayHost = host;
      overlayBtn = wrap;
    } catch (_) {}
  }

  function pickPrimaryVideo() {
    if (!document) return null;
    if (document.fullscreenElement) return null;
    const videos = document.querySelectorAll('video');
    let best = null;
    let bestScore = 0;
    const vw = window.innerWidth || 360;
    const vh = window.innerHeight || 640;

    for (let i = 0; i < Math.min(videos.length, 24); i++) {
      const v = videos[i];
      if (dismissedVideos.has(v)) continue;
      if (v.closest && v.closest('ytd-thumbnail, ytd-moving-thumbnail-renderer, #inline-preview-player, #video-preview')) continue;
      const r = v.getBoundingClientRect();
      if (r.width < 180 || r.height < 100) continue;
      if (r.bottom < 48 || r.top > vh - 48 || r.right < 40 || r.left > vw - 40) continue;
      const playing = !v.paused && !v.ended && v.readyState >= 2;
      const loaded = v.readyState >= 1 || Boolean(v.currentSrc || v.getAttribute('src'));
      if (!loaded) continue;
      const score = (playing ? 1000000 : 0) + (r.width * r.height);
      if (score > bestScore) {
        bestScore = score;
        best = { el: v, rect: r };
      }
    }
    return best;
  }

  function updateVideoOverlay(resetDim) {
    if (!isOverlayAllowed()) {
      hideVideoOverlay();
      return;
    }
    const found = pickPrimaryVideo();
    if (!found) {
      overlayTargetVideo = null;
      hideVideoOverlay();
      return;
    }
    ensureVideoOverlay();
    if (!overlayHost || !overlayBtn) return;

    const changedVideo = overlayTargetVideo !== found.el;
    overlayTargetVideo = found.el;
    const r = found.rect;
    const vw = window.innerWidth || 360;
    const btnWidth = 76;
    const top = Math.max(8, Math.min((window.innerHeight || 640) - 44, r.top + 10));
    const left = Math.max(8, Math.min(vw - btnWidth - 8, r.right - btnWidth - 10));

    overlayHost.style.top = Math.round(top) + 'px';
    overlayHost.style.left = Math.round(left) + 'px';
    overlayHost.style.display = 'block';

    if (resetDim || changedVideo) {
      overlayBtn.classList.remove('dim');
      if (overlayDimTimer) clearTimeout(overlayDimTimer);
      overlayDimTimer = setTimeout(() => {
        if (overlayBtn) overlayBtn.classList.add('dim');
      }, 4500);
    }
  }

  function scanDom() {
    if (!document) return;
    if (isKnownPage(location.href)) {
      reportCandidate(location.href, 'page', document.contentType || 'text/html', 'page', currentTitle('Media page'), null);
    } else {
      const pageKind = classifyMedia(location.href, document.contentType);
      if (pageKind) {
        reportCandidate(location.href, pageKind, document.contentType, 'page', currentTitle('Media'), null);
      }
    }

    const mediaEls = document.querySelectorAll('video, audio');
    for (let i = 0; i < Math.min(mediaEls.length, 64); i++) {
      const el = mediaEls[i];
      const fallbackKind = el.localName === 'audio' ? 'audio' : 'video';
      const urls = [el.currentSrc, el.getAttribute('src')];
      const sources = el.querySelectorAll('source');
      for (let j = 0; j < Math.min(sources.length, 16); j++) {
        urls.push(sources[j].getAttribute('src'));
      }
      for (const raw of urls) {
        if (!raw || raw.startsWith('blob:') || raw.startsWith('data:')) continue;
        const k = classifyMedia(raw, el.getAttribute('type')) || fallbackKind;
        reportCandidate(raw, k, el.getAttribute('type') || '', 'element', currentTitle('Embedded media'), null);
      }
    }

    const metas = document.querySelectorAll('meta[property], meta[name]');
    for (let i = 0; i < Math.min(metas.length, 256); i++) {
      const m = metas[i];
      const key = (m.getAttribute('property') || m.getAttribute('name') || '').toLowerCase();
      if (['og:video', 'og:video:url', 'og:video:secure_url', 'og:audio', 'og:audio:url', 'twitter:player:stream'].includes(key)) {
        const content = m.getAttribute('content');
        if (content) {
          const k = classifyMedia(content, '') || (key.startsWith('og:audio') ? 'audio' : 'video');
          reportCandidate(content, k, '', 'metadata', currentTitle('Embedded media'), null);
        }
      }
    }

    const links = document.querySelectorAll('a[href]');
    for (let i = 0; i < Math.min(links.length, 256); i++) {
      const a = links[i];
      const href = a.getAttribute('href');
      if (!href) continue;
      const k = classifyMedia(href, '');
      if (k) {
        reportCandidate(href, k, '', 'link', (a.textContent || '').trim() || currentTitle('Media link'), null);
      }
    }

    updateVideoOverlay(false);
  }

  function scheduleScan() {
    if (scanTimer !== null) return;
    scanTimer = setTimeout(() => {
      scanTimer = null;
      lastUrl = location.href;
      scanDom();
    }, 220);
  }

  // Observe SPA navigation cleanly
  const origPushState = history.pushState;
  history.pushState = maskNative(function pushState() {
    const r = origPushState.apply(this, arguments);
    scheduleScan();
    return r;
  }, 'pushState');

  const origReplaceState = history.replaceState;
  history.replaceState = maskNative(function replaceState() {
    const r = origReplaceState.apply(this, arguments);
    scheduleScan();
    return r;
  }, 'replaceState');

  function applyDesktopViewportIfNeeded() {
    try {
      if (typeof bridge.isDesktopMode !== 'function' || !bridge.isDesktopMode()) return;
      if (!document || !document.head) return;
      let meta = document.querySelector('meta[name="viewport"]');
      if (!meta) {
        meta = document.createElement('meta');
        meta.setAttribute('name', 'viewport');
        document.head.appendChild(meta);
      }
      const content = meta.getAttribute('content') || '';
      if (!content.includes('width=1024')) {
        meta.setAttribute('content', 'width=1024');
      }
    } catch (_) {}
  }

  function wireDomObservers() {
    if (!document || !document.documentElement) return;
    applyDesktopViewportIfNeeded();
    try {
      const obs = new MutationObserver(scheduleScan);
      obs.observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ['src', 'href'] });
    } catch (_) {}
    scanDom();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', wireDomObservers, { once: true });
  } else {
    wireDomObservers();
  }

  ['loadstart', 'loadedmetadata', 'play', 'playing'].forEach(ev => {
    document.addEventListener(ev, () => {
      scheduleScan();
      updateVideoOverlay(true);
    }, true);
  });
  ['popstate', 'hashchange', 'pageshow', 'yt-navigate-finish'].forEach(ev => window.addEventListener(ev, scheduleScan));
  window.addEventListener('scroll', () => updateVideoOverlay(false), { passive: true });
  window.addEventListener('resize', () => updateVideoOverlay(false), { passive: true });
  document.addEventListener('fullscreenchange', () => updateVideoOverlay(false));

  // Internal event trigger for manual Rescan / Settings refresh (zero enumerable globals).
  window.addEventListener('vg:rescan', () => {
    scanDom();
    updateVideoOverlay(true);
  });
  window.addEventListener('vg:overlay-refresh', () => {
    updateVideoOverlay(true);
  });

  setInterval(() => {
    if (location.href !== lastUrl) scheduleScan();
    else if (overlayTargetVideo) updateVideoOverlay(false);
  }, 1400);
})();
