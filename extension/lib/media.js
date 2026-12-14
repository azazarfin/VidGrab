/** Literal media URLs and bounded discovery metadata shared by classic scripts. */
(function (global) {
  'use strict';
  const MAX_CANDIDATES = 128;
  const sites = ['youtube.com', 'youtu.be', 'vimeo.com', 'dailymotion.com', 'twitch.tv',
    'twitter.com', 'x.com', 'reddit.com', 'facebook.com', 'instagram.com', 'tiktok.com', 'bilibili.com'];
  const IGNORED_SUBDOMAIN_PREFIXES = ['accounts.', 'auth.', 'login.', 'consent.', 'oauth.', 'static.',
    'staticxx.', 'pixel.', 'ads.', 'adservice.', 'studio.', 'platform.', 'apis.', 'ogs.', 'notifications.'];

  function youtubeVideoId(url) {
    const parsed = httpUrl(url);
    if (!parsed) return null;
    const host = parsed.hostname.toLowerCase();
    if (host === 'youtu.be') {
      const seg = parsed.pathname.split('/').filter(Boolean)[0] || '';
      return /^[A-Za-z0-9_-]{1,64}$/u.test(seg) ? seg : null;
    }
    if (host === 'youtube.com' || host === 'www.youtube.com' || host === 'm.youtube.com'
        || host === 'music.youtube.com' || host === 'youtube-nocookie.com' || host === 'www.youtube-nocookie.com') {
      if (parsed.pathname === '/watch') {
        const v = parsed.searchParams.get('v') || '';
        return /^[A-Za-z0-9_-]{1,64}$/u.test(v) ? v : null;
      }
      const match = /^\/(?:shorts|live|embed|v)\/([A-Za-z0-9_-]{1,64})/u.exec(parsed.pathname);
      return match ? match[1] : null;
    }
    return null;
  }

  function cleanTitle(raw, url = '') {
    let text = typeof raw === 'string' ? raw.replace(/\s+/gu, ' ').trim() : '';
    if (!text) return '';
    // Strip leading notification count like "(2) Video Title - YouTube"
    text = text.replace(/^\(\d+\)\s+/u, '');
    const host = httpUrl(url)?.hostname.toLowerCase() || '';
    if (host.includes('youtube.com') || host === 'youtu.be') {
      text = text.replace(/\s+-\s+YouTube(?:\s+Music)?$/iu, '').trim();
    } else if (host.includes('vimeo.com')) {
      text = text.replace(/\s+on\s+Vimeo$/iu, '').trim();
    } else if (host.includes('twitch.tv')) {
      text = text.replace(/\s+-\s+Twitch$/iu, '').trim();
    }
    return text.slice(0, 512);
  }

  function httpUrl(value) {
    if (typeof value !== 'string' || !value || value.length > 16384 || /[\u0000-\u0020\u007f]/u.test(value)) return null;
    try {
      const parsed = new URL(value);
      return ['http:', 'https:'].includes(parsed.protocol) && !parsed.username && !parsed.password ? parsed : null;
    } catch { return null; }
  }

  function resolve(value, base) {
    // Parsing is for validation. An already absolute signed URL keeps its bytes.
    if (httpUrl(value)) return value;
    if (typeof value !== 'string' || !value || value.length > 16384 || /[\u0000-\u0020\u007f]/u.test(value)) return null;
    try {
      if (value.startsWith('blob:') && new URL(value).protocol === 'blob:') return value;
      const absolute = new URL(value, base).href;
      return httpUrl(absolute) ? absolute : null;
    } catch { return null; }
  }

  function contentType(value) {
    if (typeof value !== 'string' || value.length > 256) return null;
    const mime = value.split(';')[0].trim().toLowerCase();
    return /^[a-z0-9.+-]+\/[a-z0-9.+-]+$/u.test(mime) ? mime : null;
  }

  function kind(url, mime = null, fallback = 'video') {
    const path = httpUrl(url)?.pathname.toLowerCase() || '';
    if (['application/vnd.apple.mpegurl', 'application/x-mpegurl', 'audio/mpegurl', 'audio/x-mpegurl'].includes(mime)
        || path.endsWith('.m3u8')) return 'hls';
    if (mime === 'application/dash+xml' || path.endsWith('.mpd')) return 'dash';
    if (mime?.startsWith('audio/') || /\.(?:mp3|wav|ogg|m4a|flac|aac|opus|weba)$/u.test(path)) return 'audio';
    if (mime?.startsWith('video/') || /\.(?:mp4|webm|mov|m4v|mkv|avi|ogv)$/u.test(path)) return 'video';
    return fallback;
  }

  function mediaHint(url, mime) { return kind(url, contentType(mime), null) !== null; }
  function referrerPolicy(value) {
    const policy = typeof value === 'string' ? value.trim().toLowerCase() : null;
    return ['no-referrer', 'no-referrer-when-downgrade', 'origin', 'origin-when-cross-origin', 'same-origin',
      'strict-origin', 'strict-origin-when-cross-origin', 'unsafe-url'].includes(policy) ? policy : null;
  }

  function referrer(source, target, value) {
    const from = httpUrl(source), to = httpUrl(target), policy = referrerPolicy(value);
    if (!from || !to || !policy || policy === 'no-referrer' || (from.protocol === 'https:' && to.protocol === 'http:')
        || (policy === 'same-origin' && from.origin !== to.origin)) return null;
    // Context forwarding is deliberately narrower than permissive page policies.
    // Paths, queries and fragments are never needed to identify the source origin.
    return from.origin + '/';
  }
  function knownPage(url) {
    const parsed = httpUrl(url);
    if (!parsed) return false;
    const host = parsed.hostname.toLowerCase();
    if (IGNORED_SUBDOMAIN_PREFIXES.some(prefix => host.startsWith(prefix))) return false;
    if (host === 'youtube.com' || host.endsWith('.youtube.com') || host === 'youtube-nocookie.com' || host.endsWith('.youtube-nocookie.com')) {
      if (!['youtube.com', 'www.youtube.com', 'm.youtube.com', 'music.youtube.com', 'youtube-nocookie.com', 'www.youtube-nocookie.com'].includes(host)) {
        return false;
      }
      if (youtubeVideoId(url)) return true;
      return parsed.pathname === '/playlist' && Boolean(parsed.searchParams.get('list'));
    }
    if (host === 'youtu.be') return Boolean(youtubeVideoId(url));
    if (!sites.some(site => host === site || host.endsWith('.' + site))) return false;
    // Ignore bare homepages (e.g. https://vimeo.com/) that are not specific media pages.
    return parsed.pathname.length > 1 || parsed.search.length > 1;
  }

  function candidate(input, scope) {
    if (!input || typeof input !== 'object' || !httpUrl(scope.frame_url) || !httpUrl(scope.page_url)) return null;
    const media = input.media_url ?? input.url;
    if (typeof media !== 'string' || media.length > 16384 || /[\u0000-\u0020\u007f]/u.test(media)) return null;
    const browserLocal = media.startsWith('blob:') && resolve(media, scope.frame_url) === media;
    if (!browserLocal && !httpUrl(media)) return null;
    const mime = contentType(input.observed_content_type);
    const source = ['element', 'source', 'page', 'metadata', 'link', 'request'].includes(input.source) ? input.source : 'element';
    return { schema_version: 1, url: browserLocal ? scope.frame_url : media, media_url: media,
      page_url: scope.page_url, frame_url: scope.frame_url, observed_content_type: mime,
      title: typeof input.title === 'string' ? input.title.slice(0, 512) : '',
      kind: browserLocal ? 'browser_stream' : kind(media, mime, input.kind === 'audio' ? 'audio' : source === 'page' ? 'page' : 'video'),
      source, confidence: source === 'page' || source === 'link' || browserLocal ? 'hint' : 'observed',
      browser_local: browserLocal, has_auth_headers: input.has_auth_headers === true,
      browser_context: scope.browser_context || null };
  }

  function deduplicate(candidates) {
    const merged = new Map();
    for (const item of candidates) {
      if (!item) continue;
      const previous = merged.get(item.media_url);
      if (previous) {
        if (!previous.observed_content_type && item.observed_content_type) {
          previous.observed_content_type = item.observed_content_type; previous.kind = item.kind;
        }
        if (previous.confidence === 'hint' && item.confidence === 'observed') {
          previous.confidence = item.confidence; previous.source = item.source;
        }
        if (item.has_auth_headers) previous.has_auth_headers = true;
      } else if (merged.size < MAX_CANDIDATES) merged.set(item.media_url, item);
    }

    const list = [...merged.values()];
    const pageUrls = new Set();
    const pageYtIds = new Set();
    for (const item of list) {
      if (item.source === 'page' && !item.browser_local) {
        pageUrls.add(item.url);
        const ytid = youtubeVideoId(item.url);
        if (ytid) pageYtIds.add(ytid);
      }
    }

    if (pageUrls.size === 0 && pageYtIds.size === 0) return list;

    return list.filter(item => {
      if (item.source === 'page') return true;
      // Drop redundant MSE blob: stream duplicates when the canonical media page URL is already present.
      if (item.browser_local && pageUrls.has(item.url)) return false;
      // Drop redundant og:video / embed aliases pointing to the exact same YouTube video ID.
      if (item.source === 'metadata') {
        const ytid = youtubeVideoId(item.media_url);
        if (ytid && pageYtIds.has(ytid)) return false;
      }
      return true;
    });
  }

  global.vidGrabMedia = { MAX_CANDIDATES, httpUrl, resolve, contentType, kind, mediaHint, referrerPolicy, referrer, knownPage, youtubeVideoId, cleanTitle, candidate, deduplicate };
})(globalThis);
