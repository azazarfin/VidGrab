import { useRef, useState } from 'react';
import type { ClipboardEvent, FormEvent } from 'react';
import type { DownloadOptions, DownloadParams, ProbeFormat, ProbeResult } from '../../../packages/protocol/generated/client';
import { companionControl, companionSession, pickUrlListFile } from '../protocol';
import { formatBytes, localInputToUtcIso, validateHttpUrl } from './format';
import { parseCurlOrFetch, suggestParentDomainPattern } from './curlParser';
import {
  IconDownload,
  IconEye,
  IconEyeOff,
  IconFolder,
  IconKey,
  IconList,
  IconPlus,
  IconSearch,
  IconSliders,
  IconX,
} from './Icons';

interface Props {
  busy: boolean;
  connected: boolean;
  instanceId?: string | null;
  supportsCustomHeaders?: boolean;
  defaultFormat: string;
  downloadDir: string;
  hasPendingRequest: boolean;
  onEnqueue: (params: DownloadParams) => Promise<void>;
  onBatchEnqueue: (items: DownloadParams[]) => Promise<{ submitted: number; total: number }>;
  onError: (message: string) => void;
}

type HostScopeMode = 'exact' | 'parent' | 'custom';

const CUSTOM_NAMING_ENABLED_KEY = 'vidgrab.customNamingEnabled';
const LAST_CUSTOM_TITLE_KEY = 'vidgrab.lastCustomTitle';

function readStoredBoolean(key: string): boolean {
  try {
    return window.localStorage?.getItem(key) === 'true';
  } catch {
    return false;
  }
}

function readStoredString(key: string): string {
  try {
    return (window.localStorage?.getItem(key) || '').trim();
  } catch {
    return '';
  }
}

function writeStoredString(key: string, value: string) {
  try {
    window.localStorage?.setItem(key, value);
  } catch {
    // Ignore storage quota or private-mode restrictions.
  }
}

function formatOptionLabel(fmt: ProbeFormat): string {
  const parts = [fmt.resolution || 'audio/other', fmt.ext];
  if (fmt.tbr) parts.push(`${Math.round(fmt.tbr)} kbps`);
  const size = fmt.filesize ?? fmt.filesize_approx;
  if (size) parts.push(formatBytes(size));
  return parts.join(' · ');
}

export function AddDownloadCard({
  busy,
  connected,
  instanceId,
  supportsCustomHeaders = true,
  defaultFormat,
  downloadDir,
  hasPendingRequest,
  onEnqueue,
  onBatchEnqueue,
  onError,
}: Props) {
  const [url, setUrl] = useState('');
  const [showOptions, setShowOptions] = useState(false);
  const [showAuth, setShowAuth] = useState(false);
  const [showPaste, setShowPaste] = useState(false);
  const [pasteText, setPasteText] = useState('');
  const [snippetBanner, setSnippetBanner] = useState('');

  // Volatile Bearer / custom request headers state (never persisted to SQLite).
  const [bearerToken, setBearerToken] = useState('');
  const [showBearer, setShowBearer] = useState(false);
  const [referer, setReferer] = useState('');
  const [originHeader, setOriginHeader] = useState('');
  const [userAgent, setUserAgent] = useState('');
  const [customHeaders, setCustomHeaders] = useState<Array<{ name: string; value: string }>>([]);
  const [hostScopeMode, setHostScopeMode] = useState<HostScopeMode>('parent');
  const [customHostsText, setCustomHostsText] = useState('');

  // Probe & options state.
  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<ProbeResult | null>(null);
  const [selectedFormatId, setSelectedFormatId] = useState('');
  const [audioOnly, setAudioOnly] = useState(false);
  const [audioFormat, setAudioFormat] = useState<'mp3' | 'm4a' | 'opus' | 'wav' | 'flac'>('mp3');
  const [priority, setPriority] = useState(0);
  const [scheduleEnabled, setScheduleEnabled] = useState(false);
  const [scheduleLocal, setScheduleLocal] = useState('');
  const [downloadSubtitles, setDownloadSubtitles] = useState(false);
  const [embedThumbnail, setEmbedThumbnail] = useState(false);

  // Sticky custom naming state (remembers the last custom title set by the user).
  const initialCustomNaming = readStoredBoolean(CUSTOM_NAMING_ENABLED_KEY);
  const initialLastCustomTitle = readStoredString(LAST_CUSTOM_TITLE_KEY);
  const [customNaming, setCustomNaming] = useState(initialCustomNaming);
  const [lastCustomTitle, setLastCustomTitle] = useState(initialLastCustomTitle);
  const [customTitle, setCustomTitle] = useState(initialCustomNaming ? initialLastCustomTitle : '');
  const [customTitleEdited, setCustomTitleEdited] = useState(false);
  const [revertedToCaptured, setRevertedToCaptured] = useState(false);
  const customTitleInputRef = useRef<HTMLInputElement | null>(null);

  function focusCustomTitle(selectAll = false) {
    requestAnimationFrame(() => {
      const el = customTitleInputRef.current;
      if (!el) return;
      el.focus();
      const len = el.value.length;
      try {
        el.setSelectionRange(selectAll ? 0 : len, len);
      } catch {
        // Ignore selection errors on unsupported inputs.
      }
    });
  }

  function handleToggleCustomNaming(enabled: boolean) {
    setCustomNaming(enabled);
    writeStoredString(CUSTOM_NAMING_ENABLED_KEY, String(enabled));
    const current = customTitle.trim();
    const captured = (probeResult?.title || '').trim();
    if (enabled) {
      setRevertedToCaptured(false);
      if (lastCustomTitle && (!customTitleEdited || !current || current === captured)) {
        setCustomTitle(lastCustomTitle);
        setCustomTitleEdited(false);
        focusCustomTitle(false);
      } else if (!lastCustomTitle) {
        if (!current && captured) {
          setCustomTitle(captured);
        }
        focusCustomTitle(true);
      } else {
        focusCustomTitle(false);
      }
    } else if (!customTitleEdited || current === lastCustomTitle) {
      setCustomTitle(captured);
      setCustomTitleEdited(false);
      setRevertedToCaptured(false);
    }
  }

  // Batch URL list state.
  const [batchUrls, setBatchUrls] = useState<Array<{ url: string; selected: boolean; error?: string }>>([]);
  const [batchSource, setBatchSource] = useState('');
  const [batchTruncated, setBatchTruncated] = useState(false);

  const activeHeaderCount =
    (bearerToken.trim() ? 1 : 0)
    + (referer.trim() ? 1 : 0)
    + (originHeader.trim() ? 1 : 0)
    + (userAgent.trim() ? 1 : 0)
    + customHeaders.filter(h => h.name.trim() && h.value.trim()).length;

  function buildAuthHeaders(): {
    headers: Record<string, string>;
    referer?: string;
    user_agent?: string;
    allowed_header_hosts: string[];
  } | null {
    const headers: Record<string, string> = {};
    const cleanBearer = bearerToken.trim();
    if (cleanBearer) {
      headers.Authorization = /^bearer\s+/i.test(cleanBearer) ? cleanBearer : `Bearer ${cleanBearer}`;
    }
    if (originHeader.trim()) {
      headers.Origin = originHeader.trim();
    }
    for (const row of customHeaders) {
      const k = row.name.trim();
      const v = row.value.trim();
      if (k && v) headers[k] = v;
    }
    const cleanRef = referer.trim() || undefined;
    const cleanUa = userAgent.trim() || undefined;
    if (!Object.keys(headers).length && !cleanRef && !cleanUa) return null;

    let allowedHosts: string[] = [];
    if (hostScopeMode === 'parent') {
      const suggested = suggestParentDomainPattern(url);
      if (suggested) allowedHosts = [suggested];
    } else if (hostScopeMode === 'custom') {
      allowedHosts = customHostsText
        .split(/[,\s]+/)
        .map(s => s.trim().toLowerCase())
        .filter(Boolean)
        .slice(0, 16);
    }

    return {
      headers,
      referer: cleanRef,
      user_agent: cleanUa,
      allowed_header_hosts: allowedHosts,
    };
  }

  async function mintVolatileAuthRef(targetUrl: string): Promise<string | undefined> {
    const authPayload = buildAuthHeaders();
    if (!authPayload) return undefined;
    if (!instanceId) {
      throw new Error('Wait for the engine to finish connecting before sending auth headers.');
    }
    if (Object.keys(authPayload.headers).length > 0 && !supportsCustomHeaders) {
      throw new Error('The active engine does not support custom auth headers. Update or switch to the Rust engine.');
    }
    const params: {
      instance_id: string;
      url: string;
      cookies: [];
      ttl_seconds: number;
      referer?: string;
      user_agent?: string;
      headers?: Record<string, string>;
      allowed_header_hosts?: string[];
    } = {
      instance_id: instanceId,
      url: targetUrl,
      cookies: [],
      ttl_seconds: 300,
    };
    if (authPayload.referer) params.referer = validateHttpUrl(authPayload.referer);
    if (authPayload.user_agent) params.user_agent = authPayload.user_agent;
    if (Object.keys(authPayload.headers).length > 0) params.headers = authPayload.headers;
    if (authPayload.allowed_header_hosts.length > 0) {
      params.allowed_header_hosts = authPayload.allowed_header_hosts;
    }
    const created = await companionControl.request('auth.create', params, {
      request_id: crypto.randomUUID(),
      idempotency_key: crypto.randomUUID(),
    });
    return created.reference;
  }

  function clearAuthHeaders() {
    setBearerToken('');
    setReferer('');
    setOriginHeader('');
    setUserAgent('');
    setCustomHeaders([]);
    setSnippetBanner('');
  }

  function applyParsedSnippet(raw: string): boolean {
    const parsed = parseCurlOrFetch(raw);
    if (!parsed) return false;
    setUrl(parsed.url);
    if (parsed.bearerToken) setBearerToken(parsed.bearerToken);
    if (parsed.referer) setReferer(parsed.referer);
    if (parsed.origin) setOriginHeader(parsed.origin);
    if (parsed.userAgent) setUserAgent(parsed.userAgent);
    if (parsed.customHeaders.length) setCustomHeaders(parsed.customHeaders);
    const parts: string[] = [];
    if (parsed.bearerToken) parts.push('Bearer token');
    if (parsed.origin) parts.push('Origin');
    if (parsed.referer) parts.push('Referer');
    if (parsed.customHeaders.length) parts.push(`+${parsed.customHeaders.length} header${parsed.customHeaders.length === 1 ? '' : 's'}`);
    setSnippetBanner(parts.length ? `Imported from cURL/fetch: ${parts.join(' · ')}` : 'Imported URL from cURL/fetch');
    if (parts.length) setShowAuth(true);
    setProbeResult(null);
    setSelectedFormatId('');
    return true;
  }

  function buildParams(targetUrl: string, includeProbe = false, authRef?: string): DownloadParams {
    const validUrl = validateHttpUrl(targetUrl);
    const params: DownloadParams = {
      url: validUrl,
      audio_only: audioOnly,
      audio_format: audioFormat,
      priority,
    };
    if (authRef) {
      params.auth_ref = authRef;
    }
    if (scheduleEnabled) {
      params.scheduled_at = localInputToUtcIso(scheduleLocal);
    }
    const options: DownloadOptions = {};
    if (downloadSubtitles) options.download_subtitles = true;
    if (embedThumbnail) options.embed_thumbnail = true;

    if (includeProbe && probeResult && probeResult.url === validUrl) {
      if (probeResult.title) {
        params.title = probeResult.title;
      }
      if (probeResult.is_playlist) {
        options.is_playlist = true;
      } else if (selectedFormatId && !audioOnly) {
        params.format_id = selectedFormatId;
        params.probe_id = probeResult.probe_id;
      }
    }

    const trimmedCustom = customTitle.trim();
    if (includeProbe && !probeResult?.is_playlist && trimmedCustom) {
      params.title = trimmedCustom;
    }

    if (Object.keys(options).length > 0) {
      params.options = options;
    }
    return params;
  }

  function applyUrlLines(rawLines: string[], sourceLabel: string, alreadyTruncated = false) {
    const cleaned = rawLines
      .map(line => line.trim())
      .filter(line => line.length > 0 && !line.startsWith('#'));
    const truncated = alreadyTruncated || cleaned.length > 200;
    const bounded = cleaned.slice(0, 200);
    const entries = bounded.map(raw => {
      try {
        return { url: validateHttpUrl(raw), selected: true };
      } catch (err) {
        return {
          url: raw,
          selected: false,
          error: err instanceof Error ? err.message : 'Invalid URL',
        };
      }
    });
    setBatchSource(sourceLabel);
    setBatchTruncated(truncated);
    setBatchUrls(entries);
  }

  async function handleInspectFormats() {
    onError('');
    let validUrl: string;
    try {
      validUrl = validateHttpUrl(url);
    } catch (reason) {
      onError(reason instanceof Error ? reason.message : String(reason));
      return;
    }
    setProbing(true);
    try {
      const authRef = await mintVolatileAuthRef(validUrl);
      const result = await companionSession.read('probes.create', {
        url: validUrl,
        ...(authRef ? { auth_ref: authRef } : {}),
      });
      setProbeResult(result);
      setSelectedFormatId('');
      if (!result.is_playlist) {
        if (customTitleEdited) {
          // Keep user's custom title edit across inspection.
        } else if (customNaming && lastCustomTitle) {
          setCustomTitle(lastCustomTitle);
          setRevertedToCaptured(false);
          focusCustomTitle(false);
        } else {
          setCustomTitle(result.title || '');
          setRevertedToCaptured(false);
        }
      }
    } catch (reason) {
      onError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setProbing(false);
    }
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    try {
      const validUrl = validateHttpUrl(url);
      const authRef = await mintVolatileAuthRef(validUrl);
      const params = buildParams(validUrl, true, authRef);
      const submittedTitle = customTitle.trim();
      const capturedTitle = probeResult && probeResult.url === validUrl ? (probeResult.title || '').trim() : '';
      const shouldRememberCustomTitle = !probeResult?.is_playlist
        && Boolean(submittedTitle)
        && !revertedToCaptured
        && (
          (customTitleEdited && submittedTitle !== capturedTitle)
          || (customNaming && (customTitleEdited || submittedTitle === lastCustomTitle))
        );
      await onEnqueue(params);
      let nextLastTitle = lastCustomTitle;
      if (shouldRememberCustomTitle) {
        nextLastTitle = submittedTitle;
        setLastCustomTitle(submittedTitle);
        writeStoredString(LAST_CUSTOM_TITLE_KEY, submittedTitle);
      }
      setUrl('');
      setProbeResult(null);
      setSelectedFormatId('');
      setSnippetBanner('');
      setCustomTitleEdited(false);
      setRevertedToCaptured(false);
      setCustomTitle(customNaming ? nextLastTitle : '');
    } catch (reason) {
      onError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  async function handleImportList() {
    onError('');
    try {
      const picked = await pickUrlListFile();
      if (!picked) return;
      applyUrlLines(picked.urls, picked.path, picked.truncated);
    } catch (reason) {
      onError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  function handleReviewPasted() {
    onError('');
    if (!pasteText.trim()) return;
    if (applyParsedSnippet(pasteText)) {
      setPasteText('');
      setShowPaste(false);
      return;
    }
    applyUrlLines(pasteText.split(/\r?\n/), 'pasted URL list');
    setPasteText('');
    setShowPaste(false);
  }

  function handleUrlPaste(event: ClipboardEvent<HTMLInputElement>) {
    const pasted = event.clipboardData?.getData('text') || '';
    if (!pasted) return;
    if (parseCurlOrFetch(pasted)) {
      event.preventDefault();
      onError('');
      applyParsedSnippet(pasted);
      return;
    }
    if (!/[\r\n]/.test(pasted)) return;
    event.preventDefault();
    onError('');
    applyUrlLines(pasted.split(/\r?\n/), 'pasted URLs');
  }

  async function handleEnqueueBatch() {
    const chosenIndices: number[] = [];
    const items: DownloadParams[] = [];
    try {
      for (let index = 0; index < batchUrls.length; index++) {
        const entry = batchUrls[index];
        if (entry.selected && !entry.error) {
          chosenIndices.push(index);
          const authRef = activeHeaderCount > 0 ? await mintVolatileAuthRef(entry.url) : undefined;
          items.push(buildParams(entry.url, false, authRef));
        }
      }
    } catch (reason) {
      onError(reason instanceof Error ? reason.message : String(reason));
      return;
    }
    if (!items.length) return;
    const result = await onBatchEnqueue(items);
    if (result.submitted === result.total) {
      setBatchUrls([]);
      setBatchSource('');
      setBatchTruncated(false);
    } else if (result.submitted > 0) {
      const done = new Set(chosenIndices.slice(0, result.submitted));
      setBatchUrls(prev => prev.filter((_, index) => !done.has(index)));
    }
  }

  const parentSuggestion = suggestParentDomainPattern(url);

  return (
    <section className="panel add-download-card" aria-labelledby="add-download-heading">
      <div className="panel-header">
        <div className="panel-title-group">
          <h2 id="add-download-heading">New download</h2>
          <span className="subtle-caption">Paste a video URL, HLS stream, or DevTools cURL command</span>
        </div>
        <div className="inline-actions">
          <button
            id="toggle-auth-headers"
            className={`ghost compact ${showAuth || activeHeaderCount > 0 ? 'is-active' : ''}`}
            type="button"
            onClick={() => setShowAuth(open => !open)}
            aria-expanded={showAuth}
          >
            <IconKey size={15} />
            <span>Headers &amp; Bearer</span>
            {activeHeaderCount > 0 && <span className="pill-count">{activeHeaderCount}</span>}
          </button>
          <button
            id="toggle-media-options"
            className={`ghost compact ${showOptions ? 'is-active' : ''}`}
            type="button"
            onClick={() => setShowOptions(open => !open)}
            aria-expanded={showOptions}
          >
            <IconSliders size={15} />
            <span>{showOptions ? 'Hide options' : 'Options'}</span>
          </button>
          <button
            className={`ghost compact ${showPaste ? 'is-active' : ''}`}
            type="button"
            onClick={() => setShowPaste(open => !open)}
            aria-expanded={showPaste}
            disabled={busy || !connected || hasPendingRequest}
          >
            <IconList size={15} />
            <span>Paste URL list</span>
          </button>
          <button
            className="ghost compact"
            type="button"
            onClick={handleImportList}
            disabled={busy || !connected || hasPendingRequest}
          >
            <IconFolder size={15} />
            <span>Import URL list…</span>
          </button>
        </div>
      </div>

      <form className="download-form" onSubmit={handleSubmit}>
        <label htmlFor="media-url" className="sr-only">Media URL</label>
        <div className="url-input-row">
          <input
            id="media-url"
            type="url"
            value={url}
            required
            maxLength={16384}
            placeholder="https://cdn.example.com/stream.m3u8 or paste Copy as cURL…"
            aria-describedby="download-help"
            onPaste={handleUrlPaste}
            onChange={event => {
              const next = event.target.value;
              setUrl(next);
              if (probeResult && next.trim() !== probeResult.url) {
                setProbeResult(null);
                setSelectedFormatId('');
                if (!customTitleEdited) {
                  setCustomTitle(customNaming ? lastCustomTitle : '');
                  setRevertedToCaptured(false);
                }
              }
            }}
          />
          <div className="download-submit-actions">
            <button
              className="secondary"
              type="button"
              onClick={() => void handleInspectFormats()}
              disabled={busy || probing || !connected || hasPendingRequest || !url.trim()}
            >
              <IconSearch size={15} />
              <span>{probing ? 'Inspecting…' : 'Inspect formats'}</span>
            </button>
            <button className="primary" type="submit" disabled={busy || probing || !connected || hasPendingRequest}>
              <IconDownload size={15} />
              <span>{busy ? 'Working…' : 'Download'}</span>
            </button>
          </div>
        </div>

        {(customNaming || (probeResult && !probeResult.is_playlist)) && (
          <div className="custom-naming-bar">
            <div className="custom-naming-head">
              <label htmlFor="desktop-custom-title" className="field-label">
                {customNaming ? 'Custom filename / title' : 'Filename / title'}
              </label>
              <div className="custom-naming-actions">
                {lastCustomTitle && customTitle.trim() !== lastCustomTitle && (
                  <button
                    type="button"
                    className="link-button compact-link"
                    onClick={() => {
                      setCustomTitle(lastCustomTitle);
                      setCustomTitleEdited(false);
                      setRevertedToCaptured(false);
                      focusCustomTitle(false);
                    }}
                  >
                    Use last
                  </button>
                )}
                {probeResult?.title && customTitle.trim() !== probeResult.title.trim() && (
                  <button
                    type="button"
                    className="link-button compact-link"
                    onClick={() => {
                      setCustomTitle(probeResult.title || '');
                      setCustomTitleEdited(false);
                      setRevertedToCaptured(true);
                      focusCustomTitle(false);
                    }}
                  >
                    Use captured
                  </button>
                )}
              </div>
            </div>
            <input
              ref={customTitleInputRef}
              id="desktop-custom-title"
              type="text"
              value={customTitle}
              placeholder={lastCustomTitle || 'Type a custom title (reused for your next video)…'}
              onChange={event => {
                setCustomTitle(event.target.value);
                setCustomTitleEdited(true);
                setRevertedToCaptured(false);
              }}
            />
            {customNaming && (
              <p className="helper custom-naming-hint">
                {lastCustomTitle
                  ? customTitle.trim() === lastCustomTitle
                    ? probeResult?.title && probeResult.title.trim() !== lastCustomTitle
                      ? `Reusing previous custom name · Captured: ${probeResult.title}`
                      : 'Reusing your previous custom name — edit for this video.'
                    : revertedToCaptured && probeResult?.title
                      ? `Using captured name · Last custom kept: ${lastCustomTitle}`
                      : probeResult?.title && probeResult.title.trim() !== customTitle.trim()
                        ? `New custom name · Captured: ${probeResult.title}`
                        : 'Will remember this custom name for your next download.'
                  : 'Set a custom name — it will stay pre-filled for your next download.'}
              </p>
            )}
          </div>
        )}

        {snippetBanner && (
          <div className="inline-notice success-tint" role="status">
            <IconKey size={15} />
            <span>{snippetBanner}</span>
            <button className="icon-clear" type="button" onClick={clearAuthHeaders} aria-label="Clear imported auth headers">
              <IconX size={14} />
            </button>
          </div>
        )}

        {showAuth && (
          <div className="drawer-section auth-drawer" aria-label="Bearer token and custom request headers">
            <div className="drawer-head">
              <div>
                <strong>Protected CDN authentication</strong>
                <p className="helper">
                  Tokens stay strictly in volatile memory and are never written to disk or history.
                </p>
              </div>
              {activeHeaderCount > 0 && (
                <button className="ghost compact" type="button" onClick={clearAuthHeaders}>
                  Clear headers
                </button>
              )}
            </div>

            <div className="auth-grid">
              <div className="field-inline full-span">
                <label htmlFor="auth-bearer-token">Bearer token (Authorization header)</label>
                <div className="secret-input-wrap">
                  <input
                    id="auth-bearer-token"
                    type={showBearer ? 'text' : 'password'}
                    value={bearerToken}
                    placeholder="eyJhbGciOiJIUzI1NiIs… (Bearer prefix optional)"
                    autoComplete="off"
                    spellCheck={false}
                    onChange={event => setBearerToken(event.target.value)}
                  />
                  <button
                    type="button"
                    className="ghost compact"
                    onClick={() => setShowBearer(v => !v)}
                    aria-label={showBearer ? 'Hide Bearer token' : 'Show Bearer token'}
                  >
                    {showBearer ? <IconEyeOff size={15} /> : <IconEye size={15} />}
                  </button>
                </div>
              </div>

              <label className="field-inline">
                Referer URL
                <input
                  id="auth-referer"
                  type="url"
                  value={referer}
                  placeholder="https://player.example.com/"
                  onChange={event => setReferer(event.target.value)}
                />
              </label>

              <label className="field-inline">
                Origin header
                <input
                  id="auth-origin"
                  type="text"
                  value={originHeader}
                  placeholder="https://player.example.com"
                  onChange={event => setOriginHeader(event.target.value)}
                />
              </label>

              <label className="field-inline">
                Custom User-Agent (optional)
                <input
                  id="auth-user-agent"
                  type="text"
                  value={userAgent}
                  placeholder="Leave blank for default"
                  onChange={event => setUserAgent(event.target.value)}
                />
              </label>

              <div className="field-inline">
                <label htmlFor="auth-host-scope">Send headers across CDN redirects</label>
                <select
                  id="auth-host-scope"
                  value={hostScopeMode}
                  onChange={event => setHostScopeMode(event.target.value as HostScopeMode)}
                >
                  <option value="exact">Exact origin only (strictest)</option>
                  <option value="parent">
                    {parentSuggestion ? `Same site (${parentSuggestion})` : 'Same parent domain (*.domain)'}
                  </option>
                  <option value="custom">Custom CDN host patterns…</option>
                </select>
              </div>

              {hostScopeMode === 'custom' && (
                <label className="field-inline full-span">
                  Allowed CDN hosts (comma-separated, e.g. *.cloudfront.net, edge.provider.com)
                  <input
                    id="auth-custom-hosts"
                    type="text"
                    value={customHostsText}
                    placeholder="*.cdn.example.com, media-edge.example.net"
                    onChange={event => setCustomHostsText(event.target.value)}
                  />
                </label>
              )}
            </div>

            <div className="custom-headers-block">
              <div className="custom-headers-head">
                <span className="field-label">Additional custom headers</span>
                <button
                  type="button"
                  className="ghost compact"
                  disabled={customHeaders.length >= 12}
                  onClick={() => setCustomHeaders(prev => [...prev, { name: '', value: '' }])}
                >
                  <IconPlus size={14} />
                  <span>Add header</span>
                </button>
              </div>
              {customHeaders.map((row, idx) => (
                <div className="custom-header-row" key={idx}>
                  <input
                    type="text"
                    aria-label={`Header name ${idx + 1}`}
                    placeholder="X-Playback-Session-Id"
                    value={row.name}
                    onChange={event =>
                      setCustomHeaders(prev => prev.map((item, i) => (i === idx ? { ...item, name: event.target.value } : item)))
                    }
                  />
                  <input
                    type="text"
                    aria-label={`Header value ${idx + 1}`}
                    placeholder="Value"
                    value={row.value}
                    onChange={event =>
                      setCustomHeaders(prev => prev.map((item, i) => (i === idx ? { ...item, value: event.target.value } : item)))
                    }
                  />
                  <button
                    type="button"
                    className="ghost compact"
                    aria-label={`Remove header ${idx + 1}`}
                    onClick={() => setCustomHeaders(prev => prev.filter((_, i) => i !== idx))}
                  >
                    <IconX size={14} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {probeResult && (
          <div className="drawer-section probe-preview" aria-label="Inspected media formats">
            <div className="batch-header">
              <div>
                <strong>{probeResult.title || 'Inspected media'}</strong>
                <p className="helper">
                  {probeResult.is_playlist
                    ? `Playlist (${probeResult.entry_count} entr${probeResult.entry_count === 1 ? 'y' : 'ies'})`
                    : `${probeResult.format_count} format${probeResult.format_count === 1 ? '' : 's'} available`}
                </p>
              </div>
              <button
                className="ghost compact"
                type="button"
                onClick={() => {
                  setProbeResult(null);
                  setSelectedFormatId('');
                }}
                disabled={busy}
              >
                Clear inspection
              </button>
            </div>
            {!probeResult.is_playlist && probeResult.formats && probeResult.formats.length > 0 && !audioOnly && (
              <div className="field-inline">
                <label htmlFor="inspected-format-select">Format / resolution</label>
                <select
                  id="inspected-format-select"
                  value={selectedFormatId}
                  onChange={event => setSelectedFormatId(event.target.value)}
                  disabled={busy}
                >
                  <option value="">App default ({defaultFormat || 'bestvideo+bestaudio/best'})</option>
                  {probeResult.formats.map(fmt => (
                    <option key={fmt.format_id} value={fmt.format_id}>
                      {formatOptionLabel(fmt)}
                    </option>
                  ))}
                </select>
              </div>
            )}
          </div>
        )}

        {showOptions && (
          <div className="drawer-section media-options-grid">
            <label className="checkbox-label">
              <input
                id="option-audio-only"
                type="checkbox"
                checked={audioOnly}
                onChange={event => setAudioOnly(event.target.checked)}
              />
              Audio only
            </label>
            {audioOnly && (
              <label className="field-inline">
                Audio format
                <select
                  value={audioFormat}
                  onChange={event => setAudioFormat(event.target.value as typeof audioFormat)}
                >
                  {['mp3', 'm4a', 'opus', 'wav', 'flac'].map(format => (
                    <option key={format} value={format}>{format.toUpperCase()}</option>
                  ))}
                </select>
              </label>
            )}
            <label className="field-inline">
              Priority
              <select
                aria-label="Priority"
                value={priority}
                onChange={event => setPriority(Number(event.target.value))}
              >
                <option value={10}>Urgent (+10)</option>
                <option value={5}>High (+5)</option>
                <option value={0}>Normal (0)</option>
                <option value={-5}>Low (-5)</option>
                <option value={-10}>Background (-10)</option>
              </select>
            </label>
            <label className="checkbox-label">
              <input
                type="checkbox"
                checked={downloadSubtitles}
                onChange={event => setDownloadSubtitles(event.target.checked)}
              />
              Download subtitles
            </label>
            <label className="checkbox-label">
              <input
                type="checkbox"
                checked={embedThumbnail}
                onChange={event => setEmbedThumbnail(event.target.checked)}
              />
              Embed thumbnail
            </label>
            <div className="schedule-row">
              <label className="checkbox-label">
                <input
                  type="checkbox"
                  checked={scheduleEnabled}
                  onChange={event => setScheduleEnabled(event.target.checked)}
                />
                Schedule start time
              </label>
              {scheduleEnabled && (
                <input
                  type="datetime-local"
                  aria-label="Scheduled start time"
                  value={scheduleLocal}
                  onChange={event => setScheduleLocal(event.target.value)}
                  required
                />
              )}
            </div>
          </div>
        )}

        <div className="meta-footer-row">
          <p className="helper meta-footer" id="download-help">
            <span>Format: <code>{defaultFormat || 'Loading…'}</code></span>
            <span className="dot-sep" aria-hidden="true">·</span>
            <span className="path-text">Save to: <code>{downloadDir || 'Loading…'}</code></span>
          </p>
          <label
            className="checkbox-label custom-naming-toggle"
            title={lastCustomTitle
              ? `Keep and edit your previous custom name ("${lastCustomTitle}")`
              : 'Keep the last custom name you set so you can edit it for the next video'}
          >
            <input
              id="option-custom-naming"
              type="checkbox"
              checked={customNaming}
              onChange={event => handleToggleCustomNaming(event.target.checked)}
            />
            <span>Custom naming</span>
          </label>
        </div>
      </form>

      {showPaste && (
        <div className="drawer-section paste-preview">
          <label htmlFor="batch-paste-input">Paste URLs (one per line)</label>
          <p className="helper">You can also paste a DevTools cURL or fetch command to auto-fill URL and Bearer headers.</p>
          <textarea
            id="batch-paste-input"
            rows={4}
            value={pasteText}
            placeholder={"https://example.com/video-1\nhttps://example.com/video-2"}
            onChange={event => setPasteText(event.target.value)}
            disabled={busy}
          />
          <div className="inline-actions">
            <button
              className="primary compact"
              type="button"
              onClick={handleReviewPasted}
              disabled={busy || !pasteText.trim()}
            >
              Review pasted URLs
            </button>
            <button
              className="ghost compact"
              type="button"
              onClick={() => {
                setPasteText('');
                setShowPaste(false);
              }}
              disabled={busy}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      {batchUrls.length > 0 && (
        <div className="drawer-section batch-preview" aria-label="Imported URL list">
          <div className="batch-header">
            <span className="helper">
              {batchUrls.filter(item => item.selected && !item.error).length} of {batchUrls.length} URLs ready from <span className="path-text">{batchSource}</span>
              {batchTruncated ? ' (truncated to 200 lines)' : ''}
            </span>
            <div className="inline-actions">
              <button
                className="ghost compact"
                type="button"
                onClick={() => { setBatchUrls([]); setBatchSource(''); }}
                disabled={busy}
              >
                Clear list
              </button>
              <button
                className="primary compact"
                type="button"
                onClick={handleEnqueueBatch}
                disabled={busy || !connected || hasPendingRequest || !batchUrls.some(item => item.selected && !item.error)}
              >
                Queue selected
              </button>
            </div>
          </div>
          <ul className="batch-list">
            {batchUrls.map((entry, idx) => (
              <li key={`${entry.url}-${idx}`} className="batch-item">
                <label className="checkbox-label">
                  <input
                    type="checkbox"
                    checked={entry.selected}
                    disabled={Boolean(entry.error)}
                    onChange={event => {
                      const checked = event.target.checked;
                      setBatchUrls(prev => prev.map((row, r) => (r === idx ? { ...row, selected: checked } : row)));
                    }}
                  />
                  <span className="path-text">{entry.url}</span>
                </label>
                {entry.error && <span className="error">{entry.error}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
