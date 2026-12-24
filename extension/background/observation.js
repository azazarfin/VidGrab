/** Optional, non-blocking HTTP metadata + volatile in-memory Bearer/CDN auth header capture. Never persists secrets to storage. */
(function (global) {
  'use strict';
  const media = global.vidGrabMedia, pending = new Map();
  const SESSION_KEY = 'vidgrabRequestObservationSession';
  const HEADER_TTL_MS = 5 * 60 * 1000;
  const MAX_CAPTURED_HEADERS = 128;
  const capturedHeaders = new Map();
  const isChromium = () => !chrome.runtime?.getURL?.('').startsWith('moz-extension://');
  let enabled = null, configuring = Promise.resolve(), sessionQueue = Promise.resolve(), memorySession = null;

  function isCapturableAuthHeader(name) {
    const lower = String(name || '').toLowerCase();
    if (!lower || lower === 'cookie' || lower === 'host' || lower === 'range'
        || lower.startsWith('sec-') || lower.startsWith('proxy-')) return false;
    return lower === 'authorization' || lower === 'origin'
      || lower === 'x-auth-token' || lower === 'x-access-token' || lower === 'x-api-key'
      || lower === 'x-playback-session-id' || lower === 'x-session-token' || lower === 'x-token'
      || lower === 'x-csrf-token' || /^x-[a-z0-9-]*(?:auth|token|key|session)[a-z0-9-]*$/u.test(lower);
  }

  function pruneCapturedHeaders(now = Date.now()) {
    for (const [k, entry] of capturedHeaders) {
      if (now - entry.capturedAt > HEADER_TTL_MS) capturedHeaders.delete(k);
    }
    while (capturedHeaders.size > MAX_CAPTURED_HEADERS) {
      capturedHeaders.delete(capturedHeaders.keys().next().value);
    }
  }

  function headerKey(tabId, frameId, url) {
    return JSON.stringify([tabId, frameId, url]);
  }

  function captureOutgoingHeaders(details) {
    if (!enabled || !Number.isInteger(details.tabId) || details.tabId < 0
        || !Number.isInteger(details.frameId) || details.frameId < 0
        || !media.httpUrl(details.url) || !Array.isArray(details.requestHeaders)) return;
    const headers = {};
    let referer = null;
    for (const item of details.requestHeaders) {
      if (!item || typeof item.name !== 'string' || typeof item.value !== 'string') continue;
      if (!item.value || item.value.length > 8192 || /[\u0000-\u001f\u007f]/u.test(item.value)) continue;
      const lower = item.name.toLowerCase();
      if (lower === 'referer' && media.httpUrl(item.value)) {
        referer = item.value;
      } else if (isCapturableAuthHeader(item.name) && Object.keys(headers).length < 16) {
        headers[item.name] = item.value;
      }
    }
    if (!Object.keys(headers).length && !referer) return;
    const now = Date.now();
    pruneCapturedHeaders(now);
    const key = headerKey(details.tabId, details.frameId, details.url);
    capturedHeaders.delete(key);
    capturedHeaders.set(key, { tabId: details.tabId, frameId: details.frameId, url: details.url, headers, referer, capturedAt: now });
  }

  function getCapturedHeaders(tabId, frameId, url) {
    pruneCapturedHeaders();
    const exact = capturedHeaders.get(headerKey(tabId, frameId, url));
    if (exact) return { headers: { ...exact.headers }, referer: exact.referer };
    // Fallback: match same tab & exact URL across frames (e.g. manifest fetched by worker/subframe).
    for (const entry of capturedHeaders.values()) {
      if (entry.tabId === tabId && entry.url === url) {
        return { headers: { ...entry.headers }, referer: entry.referer };
      }
    }
    return null;
  }

  function clearTabHeaders(tabId, frameId = null) {
    for (const [k, entry] of capturedHeaders) {
      if (entry.tabId === tabId && (frameId === null || entry.frameId === frameId)) {
        capturedHeaders.delete(k);
      }
    }
  }

  function readSession() {
    if (!chrome.storage?.session?.get) return Promise.resolve(memorySession);
    return new Promise(resolve => chrome.storage.session.get([SESSION_KEY], value =>
      resolve(chrome.runtime.lastError ? memorySession : value?.[SESSION_KEY] || null)));
  }

  function writeSession(state) {
    memorySession = state;
    if (!chrome.storage?.session?.set) return Promise.resolve();
    return new Promise(resolve => chrome.storage.session.set({ [SESSION_KEY]: state }, () => resolve()));
  }

  async function syncSessionState(granted) {
    const current = await readSession();
    let next;
    if (!isChromium()) {
      next = { wasUngranted: !granted, pendingRestart: false, delivered: false };
    } else if (!current) {
      next = { wasUngranted: !granted, pendingRestart: false, delivered: false };
    } else if (!granted) {
      next = { wasUngranted: true, pendingRestart: false, delivered: false };
    } else if (current.delivered) {
      next = { wasUngranted: false, pendingRestart: false, delivered: true };
    } else if (current.wasUngranted || current.pendingRestart) {
      next = { wasUngranted: false, pendingRestart: true, delivered: false };
    } else {
      next = { wasUngranted: false, pendingRestart: false, delivered: false };
    }
    if (!current || current.wasUngranted !== next.wasUngranted || current.pendingRestart !== next.pendingRestart || current.delivered !== next.delivered) {
      await writeSession(next);
    }
    return next;
  }

  function syncSession(granted) {
    const run = sessionQueue.then(() => syncSessionState(granted), () => syncSessionState(granted));
    sessionQueue = run.catch(() => {});
    return run;
  }

  function markDelivered() {
    const run = sessionQueue.then(async () => {
      const current = await readSession();
      if (!isChromium() || (current && current.delivered && !current.pendingRestart)) return;
      await writeSession({ wasUngranted: false, pendingRestart: false, delivered: true });
    }, () => {});
    sessionQueue = run.catch(() => {});
    return run;
  }

  async function observe(details) {
    if (!enabled || !Number.isInteger(details.tabId) || details.tabId < 0 || !Number.isInteger(details.frameId)
        || details.frameId < 0 || !media.httpUrl(details.url)) return;
    await markDelivered();
    if (details.statusCode && details.statusCode !== 304 && (details.statusCode < 200 || details.statusCode >= 300)) return;
    const mime = media.contentType(details.responseHeaders?.find(item => item.name.toLowerCase() === 'content-type')?.value);
    const path = media.httpUrl(details.url).pathname;
    if (mime === 'video/mp2t' || /\.(?:ts|m4s|m4f|cmfv|cmfa)$/iu.test(path) || !media.mediaHint(details.url, mime)) return;
    const identity = JSON.stringify([details.tabId, details.frameId, details.documentId || null, details.url, mime]);
    if (pending.has(identity)) return pending.get(identity);
    if (pending.size >= 128) return;
    const operation = (async () => {
      const permissions = await global.vidGrabAPI.getPermissions(details.url);
      if (!enabled || !permissions.request_observation_enabled || !permissions.request_observation_granted || !permissions.site_granted) return;
      const [frame, tab] = await Promise.all([
        new Promise(resolve => chrome.webNavigation.getFrame({ tabId: details.tabId, frameId: details.frameId }, value => resolve(chrome.runtime.lastError ? null : value))),
        new Promise(resolve => chrome.tabs.get(details.tabId, value => resolve(chrome.runtime.lastError ? null : value))),
      ]);
      if (!frame || !tab || !media.httpUrl(frame.url) || !media.httpUrl(tab.url)
          || (details.documentId && frame.documentId && details.documentId !== frame.documentId)
          || [frame.url, tab.url].some(url => !permissions.origins.some(pattern => global.vidGrabOriginGranted(pattern, new URL(url))))) return;
      const captured = getCapturedHeaders(details.tabId, details.frameId, details.url);
      const hasAuthHeaders = Boolean(captured && Object.keys(captured.headers).length > 0);
      await global.vidGrabDiscovery.observe({ tabId: details.tabId, frameId: details.frameId, url: details.url,
        has_auth_headers: hasAuthHeaders,
        responseHeaders: mime ? [{ name: 'Content-Type', value: mime }] : [] }, frame, tab);
    })();
    pending.set(identity, operation);
    try { await operation; } finally { pending.delete(identity); }
  }

  const beforeSend = details => { try { captureOutgoingHeaders(details); } catch {} };
  const received = details => observe(details).catch(() => {});
  const committed = details => {
    clearTabHeaders(details.tabId, details.frameId);
    return global.vidGrabDiscovery.clearFrame(details.tabId, details.frameId).catch(() => {});
  };
  function configure() {
    configuring = configuring.then(async () => {
      const permissions = await global.vidGrabAPI.getPermissions();
      const next = permissions.request_observation_enabled && permissions.request_observation_granted
        && Boolean(chrome.webRequest?.onHeadersReceived && chrome.webNavigation?.getFrame);
      if (next === enabled) return;
      enabled = next;
      if (enabled) {
        chrome.webRequest.onHeadersReceived.addListener(received, { urls: ['http://*/*', 'https://*/*'] }, ['responseHeaders']);
        if (chrome.webRequest?.onBeforeSendHeaders?.addListener) {
          try {
            chrome.webRequest.onBeforeSendHeaders.addListener(
              beforeSend,
              { urls: ['http://*/*', 'https://*/*'] },
              isChromium() ? ['requestHeaders', 'extraHeaders'] : ['requestHeaders'],
            );
          } catch {
            try {
              chrome.webRequest.onBeforeSendHeaders.addListener(beforeSend, { urls: ['http://*/*', 'https://*/*'] }, ['requestHeaders']);
            } catch {}
          }
        }
        chrome.webNavigation.onCommitted.addListener(committed);
        chrome.webNavigation.onHistoryStateUpdated?.addListener(committed);
      } else {
        chrome.webRequest?.onHeadersReceived?.removeListener(received);
        chrome.webRequest?.onBeforeSendHeaders?.removeListener(beforeSend);
        chrome.webNavigation?.onCommitted?.removeListener(committed);
        chrome.webNavigation?.onHistoryStateUpdated?.removeListener(committed);
        capturedHeaders.clear();
        await Promise.allSettled([...pending.values()]);
        await global.vidGrabDiscovery.clearRequests();
      }
    }).catch(() => {});
    return configuring;
  }

  chrome.storage.onChanged.addListener((changes, area) => { if (area === 'local' && changes.requestObservationEnabled) void configure(); });
  chrome.permissions?.onAdded?.addListener(() => { void configure(); });
  chrome.permissions?.onRemoved?.addListener(() => { void configure(); });
  global.vidGrabObservation = { configure, syncSession, getCapturedHeaders, clearTabHeaders };
  void configure();
})(globalThis);
